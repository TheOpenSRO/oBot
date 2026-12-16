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
//! walks straight. With the teleport network ([`Gates`]) a gate, a ferry or
//! an airship is taken when it is quicker: the character walks to it, asks
//! the teleport, and goes on from where it arrives. The distances, counts
//! and waits here are oBot's own choices.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use crate::behaviour::{Behaviour, Lane};
use crate::gates::{Gates, Hop, Traveller};
use crate::link::{Action, GameEvent};
use crate::place::{from_game, to_game};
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

/// How near the place to stand at a teleport the character must be to ask
/// it: well inside the reach OpenSRO's server takes a teleport from, 300
/// from an NPC and 800 from a gate's building (`teleport.Reach`).
pub const GATE_NEAR: f32 = 30.0;

/// How long after asking a teleport the character may still not have
/// arrived before the link is left out.
pub const TELEPORT_WAIT: Duration = Duration::from_secs(30);

/// A teleport the order goes by.
#[derive(Debug, Clone, Copy)]
struct Via {
    hop: Hop,
    /// When it was asked.
    asked: Option<Duration>,
}

/// What going by a teleport wants now.
enum GateStep {
    /// Walk here: to the teleport, or, without one, to the target.
    Walk(Waypoint),
    /// Ask this.
    Act(Action),
    /// Nothing: the teleport was asked.
    Wait,
}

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
    /// The order under way hunts where it arrives, within this radius in
    /// the minimap's units.
    hunt_radius: Option<f32>,
    /// The area to hunt in, the game's X and Y and a radius in the
    /// minimap's units, when one was set here.
    area: Option<(f32, f32, f32)>,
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
        desk.hunt_radius = None;
    }

    /// Go there and hunt there: arrived, or as near as the ground lets, the
    /// hunting area becomes a circle of `radius`, in the minimap's units,
    /// around the place, or around where the character stands for a
    /// monster's.
    pub fn go_and_hunt(&self, goal: Goal, radius: f32) {
        self.go(goal);
        self.0.borrow_mut().hunt_radius = Some(radius);
    }

    /// The hunting area set here: the game's X and Y of its centre, and its
    /// radius in the minimap's units. A hunt that follows the desk
    /// ([`crate::Hunt::following`]) keeps to it in place of its own.
    pub fn hunt_area(&self) -> Option<(f32, f32, f32)> {
        self.0.borrow().area
    }

    /// Sets the hunting area at once, without going there.
    pub fn set_hunt_area(&self, x: f32, y: f32, radius: f32) {
        self.0.borrow_mut().area = Some((x, y, radius));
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
    gates: Option<Gates>,
    /// The teleport the order goes by now.
    via: Option<Via>,
    /// The links taken, refused or not reached in this order: not planned
    /// again.
    used: Vec<(u16, u16)>,
    /// Where the character stood at the last decision, the game's X and Y.
    here: Option<(f32, f32)>,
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
            gates: None,
            via: None,
            used: Vec::new(),
            here: None,
        }
    }

    /// Takes a teleport of this network when it is quicker.
    pub fn with_gates(mut self, gates: Gates) -> Self {
        self.gates = (!gates.is_empty()).then_some(gates);
        self
    }

    /// The teleport, if any, that the quickest way from `me` to `target`
    /// takes first.
    fn plan_hop(&self, world: &World, me: Position, target: Waypoint) -> Option<Hop> {
        let gates = self.gates.as_ref()?;
        let frame = world.frame();
        let from = to_game(frame, me.x, me.z)?;
        let to = to_game(frame, target.x, target.z)?;
        let who = Traveller {
            speed: world.speed()?,
            level: world.level(),
            gold: world.gold(),
        };
        gates.plan(from, to, &who, &self.used)
    }

    /// The teleport under way is left out of this order.
    fn give_up_gate(&mut self) {
        if let Some(via) = self.via.take() {
            self.used.push((via.hop.gate, via.hop.to));
        }
        self.forget_way();
    }

    /// Going by a teleport: what to do about it now, toward `target`.
    fn gate_step(
        &mut self,
        world: &World,
        me: Position,
        target: Waypoint,
        now: Duration,
    ) -> GateStep {
        if self.via.is_none() && self.trip.is_none() && !self.looking {
            self.via = self
                .plan_hop(world, me, target)
                .map(|hop| Via { hop, asked: None });
        }
        let Some(via) = self.via else {
            return GateStep::Walk(target);
        };
        let Some((sx, sz)) = from_game(world.frame(), via.hop.stand.0, via.hop.stand.1) else {
            self.via = None;
            return GateStep::Walk(target);
        };
        if let Some(at) = via.asked {
            if now.saturating_sub(at) >= TELEPORT_WAIT {
                self.give_up_gate();
            }
            return GateStep::Wait;
        }
        if flat(me, sx, sz) <= GATE_NEAR {
            self.forget_way();
            self.via = Some(Via {
                asked: Some(now),
                ..via
            });
            return GateStep::Act(Action::Teleport {
                gate: via.hop.gate,
                to: via.hop.to,
            });
        }
        GateStep::Walk(Waypoint {
            x: sx,
            z: sz,
            y: None,
        })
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
        self.via = None;
        self.used.clear();
        self.forget_way();
        self.more = 0;
        self.visited.clear();
        self.heading = None;
    }

    fn end(&mut self, journey: Journey) {
        let goal = self.goal.clone();
        self.drop_order();
        let mut desk = self.orders.0.borrow_mut();
        if matches!(journey, Journey::Arrived | Journey::Near) {
            if let Some(radius) = desk.hunt_radius {
                let centre = match goal {
                    Some(Goal::Place { x, y }) => Some((x, y)),
                    _ => self.here,
                };
                if let Some((x, y)) = centre {
                    desk.area = Some((x, y, radius));
                }
            }
        }
        desk.hunt_radius = None;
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
                Some(Waypoint {
                    x: tx,
                    z: tz,
                    y: None,
                })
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
                        y: None,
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
                    return Some(Waypoint {
                        x: tx,
                        z: tz,
                        y: None,
                    });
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
        match event {
            GameEvent::EnteredWorld { .. } => {
                // Put somewhere else, by the teleport or otherwise: the way
                // is looked for again from there. A link taken is not
                // planned again in this order.
                if self.via.is_some_and(|v| v.asked.is_some()) {
                    self.give_up_gate();
                }
                self.via = None;
                self.forget_way();
            }
            GameEvent::TeleportRefused { .. } => self.give_up_gate(),
            _ => {}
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
        self.here = to_game(world.frame(), me.x, me.z);
        let target = self.target(world, me, &goal)?;
        let target = match self.gate_step(world, me, target, now) {
            GateStep::Walk(to) => to,
            GateStep::Act(action) => return Some(action),
            GateStep::Wait => return None,
        };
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
                    if self.via.is_some() {
                        // No way to the teleport: go another way.
                        self.give_up_gate();
                    } else {
                        self.leave(Journey::NoWay);
                    }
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
                    match self.via {
                        // As near a teleport as the ground lets: near
                        // enough to ask it, or not.
                        Some(via) => {
                            let stand = from_game(world.frame(), via.hop.stand.0, via.hop.stand.1);
                            if stand.is_none_or(|(x, z)| flat(me, x, z) > GATE_NEAR) {
                                self.give_up_gate();
                            }
                        }
                        None => self.leave(Journey::Near),
                    }
                }
                None
            }
            Leg::Stuck => {
                self.forget_way();
                self.more += 1;
                if self.more > MORE_WAYS {
                    if self.via.is_some() {
                        self.give_up_gate();
                        self.more = 0;
                    } else {
                        self.leave(Journey::Stuck);
                    }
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

    /// Two gates in the minimap's coordinates: one at the frame's (100, 0),
    /// one 3,000 of the minimap's units east, arriving 50 units from it.
    fn two_gates() -> crate::gates::Gates {
        use crate::gates::{GateLink, GatePoint};
        let (ax, ay) = game(100.0, 0.0);
        let point = |id, x: f32, y: f32| GatePoint {
            id,
            stand: (x, y),
            arrive: (x + 5.0, y),
        };
        crate::gates::Gates::new(
            vec![point(1, ax, ay), point(2, ax + 3000.0, ay)],
            vec![
                GateLink {
                    from: 1,
                    to: 2,
                    fee: 0,
                    levels: None,
                },
                GateLink {
                    from: 2,
                    to: 1,
                    fee: 0,
                    levels: None,
                },
            ],
        )
    }

    #[test]
    fn an_order_to_hunt_there_leaves_its_area_when_it_arrives() {
        let orders = Orders::new();
        let mut travel = Travel::new(orders.clone());
        let mut world = world_at(0.0, 0.0);
        let (x, y) = game(100.0, 0.0);
        orders.go_and_hunt(Goal::Place { x, y }, 40.0);
        assert_eq!(travel.decide(&world, secs(0.0)), walk(100.0, 0.0));
        // Not there yet: no area.
        assert_eq!(orders.hunt_area(), None);
        moved(&mut world, 95.0, 0.0);
        assert_eq!(travel.decide(&world, secs(5.0)), None);
        assert_eq!(orders.journey(), Journey::Arrived);
        assert_eq!(orders.hunt_area(), Some((x, y, 40.0)));
        // A plain order leaves the area as it is.
        orders.go(Goal::Place { x: x + 5.0, y });
        moved(&mut world, 150.0, 0.0);
        travel.decide(&world, secs(6.0));
        assert_eq!(orders.hunt_area(), Some((x, y, 40.0)));
        // Stopped on the way, an order to hunt sets none.
        orders.go_and_hunt(Goal::Place { x: x + 500.0, y }, 10.0);
        travel.decide(&world, secs(7.0));
        orders.stop();
        travel.decide(&world, secs(8.0));
        assert_eq!(orders.hunt_area(), Some((x, y, 40.0)));
    }

    #[test]
    fn takes_a_gate_when_it_is_quicker_and_goes_on_from_where_it_arrives() {
        let orders = Orders::new();
        let mut travel = Travel::new(orders.clone()).with_gates(two_gates());
        let mut world = world_at(0.0, 0.0);
        world.apply(&GameEvent::Speed(50.0));
        world.apply(&GameEvent::Level(30));
        world.apply(&GameEvent::Gold(0));
        let (gx, gy) = game(100.0, 0.0);
        orders.go(Goal::Place {
            x: gx + 3100.0,
            y: gy,
        });
        // To the gate first.
        assert_eq!(travel.decide(&world, secs(0.0)), walk(100.0, 0.0));
        moved(&mut world, 95.0, 0.0);
        assert_eq!(
            travel.decide(&world, secs(10.0)),
            Some(Action::Teleport { gate: 1, to: 2 })
        );
        // Waiting for the arrival.
        assert_eq!(travel.decide(&world, secs(11.0)), None);
        // Arrived: 30,050 east in the frame; on to the place, walking.
        world.apply(&GameEvent::EnteredWorld {
            zone: "field".to_owned(),
            frame: FRAME.to_owned(),
            position: Position {
                x: 30_150.0,
                y: 0.0,
                z: 0.0,
            },
        });
        travel.on_event(
            &world,
            &GameEvent::EnteredWorld {
                zone: "field".to_owned(),
                frame: FRAME.to_owned(),
                position: Position {
                    x: 30_150.0,
                    y: 0.0,
                    z: 0.0,
                },
            },
        );
        world.apply(&GameEvent::Speed(50.0));
        assert_eq!(travel.decide(&world, secs(30.0)), walk(31_100.0, 0.0));
        assert_eq!(travel.used, vec![(1, 2)]);
    }

    #[test]
    fn a_refused_teleport_is_left_out_and_the_character_walks() {
        let orders = Orders::new();
        let mut travel = Travel::new(orders.clone()).with_gates(two_gates());
        let mut world = world_at(95.0, 0.0);
        world.apply(&GameEvent::Speed(50.0));
        world.apply(&GameEvent::Level(30));
        let (gx, gy) = game(100.0, 0.0);
        orders.go(Goal::Place {
            x: gx + 3100.0,
            y: gy,
        });
        assert_eq!(
            travel.decide(&world, secs(0.0)),
            Some(Action::Teleport { gate: 1, to: 2 })
        );
        travel.on_event(
            &world,
            &GameEvent::TeleportRefused {
                reason: "no".to_owned(),
            },
        );
        assert_eq!(
            travel.decide(&world, secs(1.0)),
            walk(95.0 + crate::route::LONGEST_WALK, 0.0)
        );
        // The walk is a long one, asked in parts. Asked and never arrived: left out after the wait, too.
        let mut travel = Travel::new(orders.clone()).with_gates(two_gates());
        orders.go(Goal::Place {
            x: gx + 3100.0,
            y: gy,
        });
        assert_eq!(
            travel.decide(&world, secs(0.0)),
            Some(Action::Teleport { gate: 1, to: 2 })
        );
        assert_eq!(travel.decide(&world, secs(5.0)), None);
        assert_eq!(travel.decide(&world, secs(0.0) + TELEPORT_WAIT), None);
        assert_eq!(
            travel.decide(&world, secs(31.0)),
            walk(95.0 + crate::route::LONGEST_WALK, 0.0)
        );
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
                y: None,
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
        let mut travel = Travel::new(orders.clone()).finding(Finder::new(Bend(
            Waypoint {
                x: 0.0,
                z: 200.0,
                y: None,
            },
            Vec::new(),
        )));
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
            Waypoint {
                x: 0.0,
                z: 200.0,
                y: None,
            },
            vec![Waypoint {
                x: 300.0,
                z: 200.0,
                y: None,
            }],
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
