//! Going somewhere on command: to a place of the map, or to where a kind of
//! monster lives.
//!
//! Whoever runs the bot gives the order through [`Orders`], a handle the
//! behaviour shares with them. A place is the game's own X and Y, those
//! its minimap shows (see [`crate::place`]), so an order means the same
//! place from anywhere on the map. While an order is under way the
//! behaviours after this one in the lane do not act: the character does
//! not stop to fight or to pick up on the way.
//!
//! The way is found by the [`Finder`] when there is one, around what
//! stands between and across the whole map; without one the character
//! walks straight. The distances and counts here are oBot's own choices.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use crate::behaviour::{Behaviour, Lane};
use crate::link::{Action, GameEvent};
use crate::place::from_game;
use crate::route::{Finder, Found, Leg, Trip, Waypoint};
use crate::world::{EntityKind, Position, World};

/// How near the place ordered the character must come to be there.
pub const THERE: f32 = 10.0;

/// How near a monster of the kind ordered the character must come.
pub const NEAR_MONSTER: f32 = 50.0;

/// How many more ways are looked for after the character was stopped on
/// one, before the place is given up.
pub const MORE_WAYS: u32 = 3;

/// How far the end of the way may be from where it should lead before
/// another is looked for: a monster walked to moves.
const REPLAN: f32 = 30.0;

/// Where to go.
#[derive(Debug, Clone, PartialEq)]
pub enum Goal {
    /// A place: the game's X and Y.
    Place {
        /// Its X.
        x: f32,
        /// Its Y.
        y: f32,
    },
    /// Where a kind of monster lives: the nearest of the places it is put
    /// at first, then the nearest of the rest, until one of the kind is in
    /// view, and then to it.
    Monster {
        /// The names it goes by: a monster in view whose name holds one of
        /// them, in any case, is of the kind.
        names: Vec<String>,
        /// The places it is put at, each the game's X and Y.
        at: Vec<(f32, f32)>,
    },
}

/// How the last order went.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Journey {
    /// No order was given.
    #[default]
    Idle,
    /// On the way.
    Going,
    /// There: at the place, or near a monster of the kind.
    Arrived,
    /// As near the place as the ground lets: the place itself cannot be
    /// stood on, and the way the finder found ends short of it.
    Near,
    /// No way leads there.
    NoWay,
    /// The character was stopped on every way.
    Stuck,
    /// No monster of the kind was in view at any of its places.
    NoneFound,
    /// The order was taken back, the character died, or the map has no
    /// such place where it is.
    Stopped,
}

impl Journey {
    /// How it went, in words.
    pub fn words(self) -> &'static str {
        match self {
            Journey::Idle => "no order",
            Journey::Going => "on the way",
            Journey::Arrived => "there",
            Journey::Near => "as near as the ground lets",
            Journey::NoWay => "no way leads there",
            Journey::Stuck => "stopped on every way there",
            Journey::NoneFound => "none of that kind at any of its places",
            Journey::Stopped => "stopped",
        }
    }
}

#[derive(Debug, Default)]
struct Desk {
    /// An order not taken yet: a goal, or none to stop.
    asked: Option<Option<Goal>>,
    goal: Option<Goal>,
    journey: Journey,
}

/// The handle through which orders are given to a [`Travel`], and how the
/// last went is read. Clones share one desk.
#[derive(Debug, Clone, Default)]
pub struct Orders(Rc<RefCell<Desk>>);

impl Orders {
    /// A desk with no order.
    pub fn new() -> Self {
        Orders::default()
    }

    /// Go there, in place of any order under way.
    pub fn go(&self, goal: Goal) {
        let mut desk = self.0.borrow_mut();
        desk.asked = Some(Some(goal.clone()));
        desk.goal = Some(goal);
        desk.journey = Journey::Going;
    }

    /// Stop going. It is told at once, whether or not the behaviours act.
    pub fn stop(&self) {
        let mut desk = self.0.borrow_mut();
        desk.asked = Some(None);
        if desk.goal.take().is_some() {
            desk.journey = Journey::Stopped;
        }
    }

    /// How the last order went.
    pub fn journey(&self) -> Journey {
        self.0.borrow().journey
    }

    /// The order under way.
    pub fn goal(&self) -> Option<Goal> {
        self.0.borrow().goal.clone()
    }
}

/// Goes where it is ordered to. See the module.
#[derive(Debug)]
pub struct Travel {
    orders: Orders,
    finder: Option<Finder>,
    goal: Option<Goal>,
    trip: Option<Trip>,
    /// Where the way being walked leads.
    trip_to: Option<Waypoint>,
    /// The finder is looking for the way.
    looking: bool,
    /// Ways looked for again after the character was stopped on one.
    more: u32,
    /// Of a monster's places, those gone to, and the one being gone to.
    visited: Vec<usize>,
    heading: Option<usize>,
}

impl Travel {
    /// Goes where `orders` say, straight.
    pub fn new(orders: Orders) -> Self {
        Travel {
            orders,
            finder: None,
            goal: None,
            trip: None,
            trip_to: None,
            looking: false,
            more: 0,
            visited: Vec::new(),
            heading: None,
        }
    }

    /// Goes by the ways this finder finds.
    pub fn finding(mut self, finder: Finder) -> Self {
        self.finder = Some(finder);
        self
    }

    fn forget_way(&mut self) {
        self.trip = None;
        self.trip_to = None;
        self.looking = false;
    }

    /// Forgets the order under way, and leaves the desk as it is.
    fn drop_order(&mut self) {
        self.goal = None;
        self.forget_way();
        self.more = 0;
        self.visited.clear();
        self.heading = None;
    }

    fn end(&mut self, journey: Journey) {
        self.drop_order();
        let mut desk = self.orders.0.borrow_mut();
        desk.goal = None;
        desk.journey = journey;
    }

    /// The place being gone to is left: a monster's is visited, a place is
    /// given up as `journey`.
    fn leave(&mut self, journey: Journey) {
        match self.heading.take() {
            Some(place) => {
                self.visited.push(place);
                self.forget_way();
                self.more = 0;
            }
            None => self.end(journey),
        }
    }

    /// Where to walk to now; `None` once the order is done.
    fn target(&mut self, world: &World, me: Position, goal: &Goal) -> Option<Waypoint> {
        let frame = world.frame();
        match goal {
            Goal::Place { x, y } => {
                let Some((tx, tz)) = from_game(frame, *x, *y) else {
                    self.end(Journey::Stopped);
                    return None;
                };
                if flat(me, tx, tz) <= THERE {
                    self.end(Journey::Arrived);
                    return None;
                }
                Some(Waypoint { x: tx, z: tz })
            }
            Goal::Monster { names, at } => {
                let wanted: Vec<String> = names.iter().map(|n| n.to_lowercase()).collect();
                let seen = world
                    .entities()
                    .filter(|e| e.kind == EntityKind::Monster && e.alive)
                    .filter(|e| {
                        e.name.as_ref().is_some_and(|n| {
                            let n = n.to_lowercase();
                            wanted
                                .iter()
                                .any(|w| !w.is_empty() && n.contains(w.as_str()))
                        })
                    })
                    .map(|e| e.position)
                    .min_by(|a, b| flat(me, a.x, a.z).total_cmp(&flat(me, b.x, b.z)));
                if let Some(monster) = seen {
                    self.heading = None;
                    if flat(me, monster.x, monster.z) <= NEAR_MONSTER {
                        self.end(Journey::Arrived);
                        return None;
                    }
                    return Some(Waypoint {
                        x: monster.x,
                        z: monster.z,
                    });
                }
                loop {
                    let nearest = at
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| !self.visited.contains(i))
                        .filter_map(|(i, (x, y))| from_game(frame, *x, *y).map(|p| (i, p)))
                        .min_by(|(_, a), (_, b)| flat(me, a.0, a.1).total_cmp(&flat(me, b.0, b.1)));
                    let Some((place, (tx, tz))) = nearest else {
                        self.end(Journey::NoneFound);
                        return None;
                    };
                    if self.heading != Some(place) {
                        self.forget_way();
                        self.more = 0;
                        self.heading = Some(place);
                    }
                    if flat(me, tx, tz) <= THERE {
                        self.visited.push(place);
                        self.heading = None;
                        continue;
                    }
                    return Some(Waypoint { x: tx, z: tz });
                }
            }
        }
    }
}

fn flat(a: Position, x: f32, z: f32) -> f32 {
    (a.x - x).hypot(a.z - z)
}

impl Behaviour for Travel {
    fn name(&self) -> &str {
        "travel"
    }

    fn lane(&self) -> Lane {
        Lane::Body
    }

    /// Above going to town, the route and the hunt: an order of the person
    /// running the bot comes first. Below reviving and the time limit.
    fn priority(&self) -> i32 {
        70
    }

    fn on_event(&mut self, _world: &World, event: &GameEvent) {
        if matches!(event, GameEvent::EnteredWorld { .. }) {
            // Put somewhere else: the way is looked for again from there.
            self.forget_way();
        }
    }

    fn holds_lane(&self) -> bool {
        self.goal.is_some()
    }

    fn decide(&mut self, world: &World, now: Duration) -> Option<Action> {
        let asked = self.orders.0.borrow_mut().asked.take();
        // The desk already tells the order taken: `Orders` wrote it.
        if let Some(asked) = asked {
            self.drop_order();
            self.goal = asked;
        }
        let goal = self.goal.clone()?;
        if world.health().is_some_and(|h| h.current == 0) {
            self.end(Journey::Stopped);
            return None;
        }
        let me = world.position()?;
        let target = self.target(world, me, &goal)?;
        if self
            .trip_to
            .is_some_and(|to| (to.x - target.x).hypot(to.z - target.z) > REPLAN)
        {
            self.forget_way();
        }
        if self.trip.is_none() {
            let found = match &self.finder {
                Some(finder) => finder.way(world.frame(), me, target),
                None => Found::Way(vec![target]),
            };
            match found {
                Found::Way(points) if !points.is_empty() => {
                    self.looking = false;
                    self.trip = Some(Trip::found(points));
                    self.trip_to = Some(target);
                }
                Found::Way(_) | Found::NoWay => {
                    self.leave(Journey::NoWay);
                    return None;
                }
                Found::Looking => {
                    self.looking = true;
                    return None;
                }
            }
        }
        match self.trip.as_mut()?.step(world, me, now) {
            Leg::Walk(action) => Some(action),
            Leg::Wait => None,
            Leg::Done => {
                // A way that ends short of the place it was found to: the
                // place cannot be stood on (`obot_nav::find_path`), and
                // the character is as near as the ground lets.
                let short = self.trip_to.is_some_and(|to| flat(me, to.x, to.z) > THERE);
                self.forget_way();
                if short {
                    self.leave(Journey::Near);
                }
                None
            }
            Leg::Stuck => {
                self.forget_way();
                self.more += 1;
                if self.more > MORE_WAYS {
                    self.leave(Journey::Stuck);
                }
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::EntityId;

    const FRAME: &str = "97/168";

    /// The game's X and Y of the frame's point `x`, `z`.
    fn game(x: f32, z: f32) -> (f32, f32) {
        crate::place::to_game(FRAME, x, z).unwrap()
    }

    fn world_at(x: f32, z: f32) -> World {
        let mut world = World::new();
        world.apply(&GameEvent::Connected);
        world.apply(&GameEvent::EnteredWorld {
            zone: "field".to_owned(),
            frame: FRAME.to_owned(),
            position: Position { x, y: 0.0, z },
        });
        world
    }

    fn walk(x: f32, z: f32) -> Option<Action> {
        Some(Action::MoveTo(Position { x, y: 0.0, z }))
    }

    fn moved(world: &mut World, x: f32, z: f32) {
        world.apply(&GameEvent::SelfMoved {
            position: Position { x, y: 0.0, z },
        });
    }

    fn secs(s: f32) -> Duration {
        Duration::from_secs_f32(s)
    }

    /// A finder whose way ends short of every place: as near as the ground
    /// lets.
    struct Short;

    impl crate::route::WayFinder for Short {
        fn way(&mut self, _frame: &str, from: Position, to: Waypoint) -> Found {
            let (dx, dz) = (to.x - from.x, to.z - from.z);
            let k = (1.0 - 40.0 / dx.hypot(dz)).max(0.0);
            Found::Way(vec![Waypoint {
                x: from.x + dx * k,
                z: from.z + dz * k,
            }])
        }
    }

    #[test]
    fn a_way_that_ends_short_of_a_place_is_as_near_as_the_ground_lets() {
        let orders = Orders::new();
        let mut travel = Travel::new(orders.clone()).finding(Finder::new(Short));
        let mut world = world_at(0.0, 0.0);
        let (x, y) = game(300.0, 0.0);
        orders.go(Goal::Place { x, y });
        assert_eq!(travel.decide(&world, secs(0.0)), walk(260.0, 0.0));
        moved(&mut world, 260.0, 0.0);
        assert_eq!(travel.decide(&world, secs(1.0)), None);
        assert_eq!(orders.journey(), Journey::Near);
        assert_eq!(orders.journey().words(), "as near as the ground lets");
        assert!(!travel.holds_lane());
    }

    /// A finder whose way anywhere goes by one point first; none to the
    /// places it is told.
    struct Bend(Waypoint, Vec<Waypoint>);

    impl crate::route::WayFinder for Bend {
        fn way(&mut self, _frame: &str, _from: Position, to: Waypoint) -> Found {
            if self.1.iter().any(|w| (w.x - to.x).hypot(w.z - to.z) < 1.0) {
                Found::NoWay
            } else {
                Found::Way(vec![self.0, to])
            }
        }
    }

    #[test]
    fn goes_to_a_place_by_the_way_found_and_is_there() {
        let mut world = world_at(0.0, 0.0);
        let orders = Orders::new();
        let mut travel = Travel::new(orders.clone())
            .finding(Finder::new(Bend(Waypoint { x: 0.0, z: 200.0 }, Vec::new())));
        assert_eq!(travel.decide(&world, secs(0.0)), None);
        assert!(!travel.holds_lane());
        assert_eq!(orders.journey(), Journey::Idle);
        let (x, y) = game(300.0, 200.0);
        orders.go(Goal::Place { x, y });
        assert_eq!(orders.journey(), Journey::Going);
        assert_eq!(travel.decide(&world, secs(1.0)), walk(0.0, 200.0));
        assert!(travel.holds_lane());
        moved(&mut world, 0.0, 200.0);
        assert_eq!(travel.decide(&world, secs(2.0)), walk(300.0, 200.0));
        moved(&mut world, 300.0, 200.0);
        travel.decide(&world, secs(3.0));
        travel.decide(&world, secs(3.1));
        assert_eq!(orders.journey(), Journey::Arrived);
        assert_eq!(orders.goal(), None);
        assert!(!travel.holds_lane());
    }

    #[test]
    fn says_so_when_no_way_leads_there() {
        let world = world_at(0.0, 0.0);
        let orders = Orders::new();
        let mut travel = Travel::new(orders.clone()).finding(Finder::new(Bend(
            Waypoint { x: 0.0, z: 200.0 },
            vec![Waypoint { x: 300.0, z: 200.0 }],
        )));
        let (x, y) = game(300.0, 200.0);
        orders.go(Goal::Place { x, y });
        assert_eq!(travel.decide(&world, secs(0.0)), None);
        assert_eq!(orders.journey(), Journey::NoWay);
        assert!(!travel.holds_lane());
    }

    #[test]
    fn walks_straight_without_a_finder_and_stops_when_told() {
        let world = world_at(0.0, 0.0);
        let orders = Orders::new();
        let mut travel = Travel::new(orders.clone());
        let (x, y) = game(-500.0, 40.0);
        orders.go(Goal::Place { x, y });
        assert_eq!(travel.decide(&world, secs(0.0)), walk(-500.0, 40.0));
        orders.stop();
        assert_eq!(travel.decide(&world, secs(1.0)), None);
        assert_eq!(orders.journey(), Journey::Stopped);
        assert!(!travel.holds_lane());
    }

    #[test]
    fn goes_to_the_nearest_place_of_a_monster_then_to_one_in_view() {
        let mut world = world_at(0.0, 0.0);
        let orders = Orders::new();
        let mut travel = Travel::new(orders.clone());
        orders.go(Goal::Monster {
            names: vec!["wolf".to_owned()],
            at: vec![game(900.0, 0.0), game(0.0, 400.0)],
        });
        // The nearer of its two places first.
        assert_eq!(travel.decide(&world, secs(0.0)), walk(0.0, 400.0));
        moved(&mut world, 0.0, 400.0);
        // None there: on to the other.
        assert_eq!(travel.decide(&world, secs(1.0)), walk(900.0, 0.0));
        // One comes into view on the way: to it.
        let id = EntityId::monster(1);
        world.apply(&GameEvent::EntityAppeared {
            id,
            kind: EntityKind::Monster,
            position: Position {
                x: 300.0,
                y: 0.0,
                z: 400.0,
            },
        });
        world.apply(&GameEvent::EntityNamed {
            id,
            name: "Old Wolf".to_owned(),
        });
        assert_eq!(travel.decide(&world, secs(2.0)), walk(300.0, 400.0));
        moved(&mut world, 280.0, 400.0);
        travel.decide(&world, secs(3.0));
        assert_eq!(orders.journey(), Journey::Arrived);
    }

    #[test]
    fn says_so_when_no_monster_of_the_kind_is_at_any_of_its_places() {
        let mut world = world_at(0.0, 0.0);
        let orders = Orders::new();
        let mut travel = Travel::new(orders.clone());
        orders.go(Goal::Monster {
            names: vec!["wolf".to_owned()],
            at: vec![game(0.0, 100.0)],
        });
        assert_eq!(travel.decide(&world, secs(0.0)), walk(0.0, 100.0));
        moved(&mut world, 0.0, 100.0);
        travel.decide(&world, secs(1.0));
        assert_eq!(orders.journey(), Journey::NoneFound);
        assert!(!travel.holds_lane());
    }

    #[test]
    fn a_stop_is_told_at_once_and_a_new_order_replaces_the_last() {
        let world = world_at(0.0, 0.0);
        let orders = Orders::new();
        let mut travel = Travel::new(orders.clone());
        let (x, y) = game(500.0, 0.0);
        orders.go(Goal::Place { x, y });
        orders.stop();
        // Before the behaviour is asked: the bot may not be acting.
        assert_eq!(orders.journey(), Journey::Stopped);
        assert_eq!(orders.goal(), None);
        assert_eq!(travel.decide(&world, secs(0.0)), None);
        assert_eq!(orders.journey(), Journey::Stopped);
        // Stopping with no order under way leaves the last word.
        orders.stop();
        assert_eq!(orders.journey(), Journey::Stopped);

        orders.go(Goal::Place { x, y });
        assert_eq!(travel.decide(&world, secs(1.0)), walk(500.0, 0.0));
        let (x, y) = game(0.0, -300.0);
        orders.go(Goal::Place { x, y });
        assert_eq!(travel.decide(&world, secs(2.0)), walk(0.0, -300.0));
        assert_eq!(orders.journey(), Journey::Going);
    }

    #[test]
    fn a_dead_character_stops_going() {
        let mut world = world_at(0.0, 0.0);
        let orders = Orders::new();
        let mut travel = Travel::new(orders.clone());
        let (x, y) = game(500.0, 0.0);
        orders.go(Goal::Place { x, y });
        travel.decide(&world, secs(0.0));
        world.apply(&GameEvent::Health(crate::world::Gauge {
            current: 0,
            max: 100,
        }));
        assert_eq!(travel.decide(&world, secs(1.0)), None);
        assert_eq!(orders.journey(), Journey::Stopped);
    }
}
