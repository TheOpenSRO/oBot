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

/// How many times a teleport may be refused before its link is left out:
/// a refusal can be for the moment only, as a client's while it shows a
/// loading screen (OpenSRO's `docs/protocol/bot_bridge.md`). oBot's own
/// choice.
pub const TELEPORT_REFUSALS: u32 = 3;

/// How long after a refusal the teleport is asked again. oBot's own
/// choice.
pub const TELEPORT_RETRY: Duration = Duration::from_secs(3);

/// A teleport the order goes by.
#[derive(Debug, Clone, Copy)]
struct Via {
    hop: Hop,
    /// When it was asked.
    asked: Option<Duration>,
    /// How many times it was refused.
    refused: u32,
    /// Not asked again before this: it was refused.
    again: Option<Duration>,
}

impl Via {
    fn by(hop: Hop) -> Self {
        Via {
            hop,
            asked: None,
            refused: 0,
            again: None,
        }
    }
}

/// What going by a teleport wants now.
enum GateStep {
    /// Walk here: to the teleport, or, without one, to the target.
    Walk(Waypoint),
    /// Ask this.
    Act(Action),
    /// No further action this step.
    Wait,
}

/// Where to go.
#[derive(Debug, Clone, PartialEq)]
pub enum Goal {
    /// A point on a single dungeon map, in world units.
    Dungeon {
        /// The full region id, including the dungeon bit.
        region: u16,
        /// World X.
        x: f32,
        /// World Z (opposite the map's north axis).
        z: f32,
    },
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
    picker: bool,
    quick_pick: Option<Duration>,
    /// The monster list can arrive before the character's first level.
    awaiting_level: bool,
    /// An order not taken yet: a goal, or none to stop.
    asked: Option<Option<Goal>>,
    goal: Option<Goal>,
    journey: Journey,
    /// The order under way hunts where it arrives, within this radius in
    /// the minimap's units.
    hunt_radius: Option<f32>,
    /// A new pickup limit takes effect with its hunting area on arrival.
    pending_pick_radius: Option<f32>,
    pending_polygon: Option<crate::polygon::Polygon>,
    polygon: Option<crate::polygon::Polygon>,
    pick_radius: Option<f32>,
    /// Set only when a hunt follows this desk. Plain place orders inherit it.
    place_radius: Option<f32>,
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

    pub(crate) fn register_picker(&self) {
        self.0.borrow_mut().picker = true;
    }

    // A hunt can offer one turn to the picker between fights. A plugin
    // using that turn must not leave a pending order for a later step.
    pub(crate) fn offer_pick(&self, now: Duration) -> bool {
        let mut desk = self.0.borrow_mut();
        desk.quick_pick = desk.picker.then_some(now);
        desk.picker
    }

    pub(crate) fn take_pick(&self, now: Duration) -> bool {
        self.0.borrow_mut().quick_pick.take() == Some(now)
    }

    pub(crate) fn await_level(&self, waiting: bool) {
        self.0.borrow_mut().awaiting_level = waiting;
    }

    pub(crate) fn awaiting_level(&self) -> bool {
        self.0.borrow().awaiting_level
    }

    pub(crate) fn hunt_at_places(&self, radius: f32) {
        self.0.borrow_mut().place_radius = Some(radius);
    }

    /// Go there, in place of any order under way. A hunt following this
    /// desk moves its circle on arrival at a place, not a monster.
    pub fn go(&self, goal: Goal) {
        let mut desk = self.0.borrow_mut();
        desk.awaiting_level = false;
        desk.asked = Some(Some(goal.clone()));
        desk.pending_pick_radius = None;
        desk.pending_polygon = None;
        desk.hunt_radius = match goal {
            Goal::Place { .. } => desk.place_radius,
            Goal::Monster { .. } | Goal::Dungeon { .. } => None,
        };
        desk.goal = Some(goal);
        desk.journey = Journey::Going;
    }

    /// Go there and hunt there: arrived, or as near as the ground lets, the
    /// hunting area becomes a circle of `radius`, in the minimap's units,
    /// around the place, or around where the character stands for a
    /// monster's.
    pub fn go_and_hunt(&self, goal: Goal, radius: f32) {
        self.go(goal);
        self.0.borrow_mut().hunt_radius = Some(radius);
    }

    pub(crate) fn go_to_area(
        &self,
        goal: Goal,
        radius: f32,
        pick_radius: Option<f32>,
        polygon: Option<crate::polygon::Polygon>,
    ) {
        self.go_and_hunt(goal, radius);
        let mut desk = self.0.borrow_mut();
        desk.pending_pick_radius = pick_radius;
        desk.pending_polygon = polygon;
    }

    pub(crate) fn polygon(&self) -> Option<crate::polygon::Polygon> {
        self.0.borrow().polygon.clone()
    }

    pub(crate) fn pick_radius(&self) -> Option<f32> {
        self.0.borrow().pick_radius
    }

    /// The hunting area set here: the game's X and Y of its centre, and its
    /// radius in the minimap's units. A hunt that follows the desk
    /// ([`crate::Hunt::following`]) keeps to it in place of its own.
    pub fn hunt_area(&self) -> Option<(f32, f32, f32)> {
        self.0.borrow().area
    }

    /// Sets the hunting area at once, without going there.
    pub fn set_hunt_area(&self, x: f32, y: f32, radius: f32) {
        let mut desk = self.0.borrow_mut();
        desk.awaiting_level = false;
        desk.area = Some((x, y, radius));
        desk.pick_radius = None;
        desk.polygon = None;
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

/// How long the way a character walks may get no shorter before it is
/// given up for a teleport, or a teleport for it ([`Travel`]). oBot's own.
pub const PROGRESS_PATIENCE: Duration = Duration::from_secs(120);

/// How much shorter counts as shorter. oBot's own.
const PROGRESS: f32 = 100.0;

/// How many times in an order a teleport is planned because no walk led
/// where it goes. oBot's own.
const WALKS_FAILED: u32 = 3;

/// Goes where it is ordered to. See the module.
#[derive(Debug)]
pub struct Travel {
    portal_wait: Option<Duration>,
    orders: Orders,
    finder: Option<Finder>,
    goal: Option<Goal>,
    /// Keep lower priority movement (including a trip home) from
    /// undoing an order until the player stops it or gives another.
    staying: bool,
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
    /// Links ruled out by visited points, a refusal or an unreachable gate.
    used: Vec<(u16, u16)>,
    /// Where the character stood at the last decision, the game's X and Y.
    here: Option<(f32, f32)>,
    /// No walk led where the order goes, from where the character stood:
    /// a teleport is planned without the walk there.
    walk_failed: bool,
    /// How many times in this order no walk led there.
    walks_failed: u32,
    /// The place walked to, the nearest the character came to it, and
    /// since when.
    progress: Option<(Waypoint, f32, Duration)>,
    /// The teleport asked was refused, and that is not dealt with yet.
    refused: bool,
}

impl Travel {
    /// Goes where `orders` say, straight.
    pub fn new(orders: Orders) -> Self {
        Travel {
            portal_wait: None,
            orders,
            finder: None,
            goal: None,
            staying: false,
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
            walk_failed: false,
            walks_failed: 0,
            progress: None,
            refused: false,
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
        self.hop(world, me, target, self.walk_failed)
    }

    /// The teleport, if any, the plan from `me` to `target` takes first;
    /// `across`, without the walk there.
    fn hop(&self, world: &World, me: Position, target: Waypoint, across: bool) -> Option<Hop> {
        let gates = self.gates.as_ref()?;
        let frame = world.frame();
        let from = to_game(frame, me.x, me.z)?;
        let to = to_game(frame, target.x, target.z)?;
        let who = Traveller {
            speed: world.speed()?,
            level: world.level(),
            gold: world.gold(),
        };
        if across {
            gates.plan_across(from, to, &who, &self.used)
        } else {
            gates.plan(from, to, &who, &self.used)
        }
    }

    /// The teleport, if any, that is quicker than walking `way` from `me`
    /// to `target`.
    fn hop_against(
        &self,
        world: &World,
        me: Position,
        target: Waypoint,
        way: &[Waypoint],
    ) -> Option<Hop> {
        let gates = self.gates.as_ref()?;
        let speed = world.speed().filter(|s| *s > 0.0)?;
        let mut at = (me.x, me.z);
        let mut length = 0.0;
        for p in way {
            length += (p.x - at.0).hypot(p.z - at.1);
            at = (p.x, p.z);
        }
        let frame = world.frame();
        let from = to_game(frame, me.x, me.z)?;
        let to = to_game(frame, target.x, target.z)?;
        let who = Traveller {
            speed,
            level: world.level(),
            gold: world.gold(),
        };
        gates.plan_against(from, to, &who, &self.used, length / speed)
    }

    /// Whether the way being walked to `target`, the place or a teleport's
    /// stand, got no shorter in [`PROGRESS_PATIENCE`], as when the ways
    /// found lead round and back to where a walk stops: to a stand, that
    /// teleport is given up; to the place, a teleport is planned instead.
    /// Without one it walks on.
    fn got_nowhere(
        &mut self,
        world: &World,
        me: Position,
        target: Waypoint,
        now: Duration,
    ) -> bool {
        let Some(left) = self.trip.as_ref().map(|trip| trip.left(me)) else {
            return false;
        };
        match self.progress {
            Some((to, best, since)) if (to.x - target.x).hypot(to.z - target.z) <= REPLAN => {
                if left < best - PROGRESS {
                    self.progress = Some((to, left, now));
                    return false;
                }
                if now.saturating_sub(since) < PROGRESS_PATIENCE {
                    return false;
                }
                self.progress = None;
                if self.via.is_some() {
                    self.give_up_gate();
                    return true;
                }
                match self.hop(world, me, target, true) {
                    Some(hop) => {
                        self.forget_way();
                        self.via = Some(Via::by(hop));
                        true
                    }
                    None => false,
                }
            }
            _ => {
                self.progress = Some((target, left, now));
                false
            }
        }
    }

    /// No walk leads where the order goes from here: with teleports, the
    /// next plan takes one, [`WALKS_FAILED`] times in an order at most;
    /// otherwise, or then, the place is given up as `journey`.
    fn no_walk(&mut self, journey: Journey) {
        self.forget_way();
        self.more = 0;
        if self.gates.is_some() && !self.walk_failed && self.walks_failed < WALKS_FAILED {
            self.walk_failed = true;
            self.walks_failed += 1;
        } else {
            self.walk_failed = false;
            self.leave(journey);
        }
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
            self.via = self.plan_hop(world, me, target).map(Via::by);
            if self.walk_failed && self.via.is_none() {
                // The finder already answered. Do not repeat the same
                // search after running out of gates.
                self.walk_failed = false;
                self.leave(Journey::NoWay);
                return GateStep::Wait;
            }
        }
        if std::mem::take(&mut self.refused) {
            // Refused: asked again in a while, and left out only when it
            // is refused time after time.
            match self.via.as_mut() {
                Some(via) if via.asked.is_some() => {
                    via.refused += 1;
                    via.asked = None;
                    via.again = Some(now + TELEPORT_RETRY);
                    if via.refused >= TELEPORT_REFUSALS {
                        self.give_up_gate();
                    }
                }
                _ => {}
            }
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
            if via.again.is_some_and(|again| now < again) {
                return GateStep::Wait;
            }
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
        self.portal_wait = None;
        self.trip = None;
        self.trip_to = None;
        self.looking = false;
    }

    /// Forgets the order under way, and leaves the desk as it is.
    fn drop_order(&mut self) {
        self.staying = false;
        self.goal = None;
        self.via = None;
        self.used.clear();
        self.forget_way();
        self.more = 0;
        self.walk_failed = false;
        self.walks_failed = 0;
        self.progress = None;
        self.refused = false;
        self.visited.clear();
        self.heading = None;
    }

    fn end(&mut self, journey: Journey) {
        let goal = self.goal.clone();
        self.drop_order();
        let mut desk = self.orders.0.borrow_mut();
        let arrived = matches!(journey, Journey::Arrived | Journey::Near);
        self.staying = journey == Journey::NoWay
            || (arrived
                && matches!(goal, Some(Goal::Place { .. } | Goal::Dungeon { .. }))
                && desk.place_radius.is_none());
        if arrived {
            if let Some(radius) = desk.hunt_radius {
                let centre = match goal {
                    Some(Goal::Place { x, y }) => Some((x, y)),
                    _ => self.here,
                };
                if let Some((x, y)) = centre {
                    desk.area = Some((x, y, radius));
                    desk.pick_radius = desk.pending_pick_radius;
                    desk.polygon = desk.pending_polygon.take();
                }
            }
        }
        desk.hunt_radius = None;
        desk.pending_pick_radius = None;
        desk.pending_polygon = None;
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
            Goal::Dungeon { region, x, z } => {
                if frame
                    .strip_prefix("dungeon/")
                    .and_then(|id| id.parse::<u16>().ok())
                    != Some(*region)
                {
                    self.end(Journey::Stopped);
                    return None;
                }
                if flat(me, *x, *z) <= THERE {
                    self.end(Journey::Arrived);
                    return None;
                }
                Some(Waypoint {
                    x: *x,
                    z: *z,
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
                // A refusal only rules out a link after retries. An arrival
                // rules out both points for this order, across replans.
                if let (Some(gates), Some(via)) = (&self.gates, self.via) {
                    if via.asked.is_some() && !self.refused {
                        gates.exclude_visited(via.hop, &mut self.used);
                    }
                }
                self.via = None;
                self.walk_failed = false;
                self.progress = None;
                self.refused = false;
                // A new place: the ways the character was stopped on
                // elsewhere do not count against it.
                self.more = 0;
                self.forget_way();
            }
            GameEvent::TeleportRefused { .. } => self.refused = true,
            _ => {}
        }
    }

    fn holds_lane(&self) -> bool {
        self.goal.is_some() || self.staying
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
        if self.got_nowhere(world, me, target, now) {
            return None;
        }
        if self.trip.is_none() {
            let found = match &self.finder {
                Some(finder) => finder.way(world.frame(), me, target),
                None => Found::Way(vec![target]),
            };
            match found {
                Found::Way(points) if !points.is_empty() => {
                    self.looking = false;
                    // The way found may go a long way round: a teleport is
                    // weighed against its length.
                    if self.via.is_none() {
                        if let Some(hop) = self.hop_against(world, me, target, &points) {
                            self.via = Some(Via::by(hop));
                            return None;
                        }
                    }
                    self.trip = Some(Trip::found(points));
                    self.trip_to = Some(target);
                }
                Found::Way(_) | Found::NoWay => {
                    if self.via.is_some() {
                        // No way to the teleport: go another way.
                        self.give_up_gate();
                    } else {
                        self.no_walk(Journey::NoWay);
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
                if short && matches!(goal, Goal::Dungeon { .. }) {
                    // A partial dungeon path ends at a walk-in. EnteredWorld
                    // drops the old route and resumes from the new position.
                    let since = *self.portal_wait.get_or_insert(now);
                    if self.refused || now.saturating_sub(since) >= TELEPORT_WAIT {
                        self.end(Journey::NoWay);
                    }
                    return None;
                }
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
                        self.no_walk(Journey::Stuck);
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
    fn pickup_circle_changes_on_arrival_and_only_with_the_hunting_area() {
        let orders = Orders::new();
        let mut travel = Travel::new(orders.clone());
        let mut world = world_at(0.0, 0.0);
        let (x, y) = game(100.0, 0.0);
        let mut area = crate::NamedArea {
            name: "A".into(),
            x,
            y,
            radius: 30.0,
            levels: None,
            pick_radius: Some(2.5),
            polygon: Some([[x, y], [x + 1.0, y], [x, y + 1.0]].into()),
        };
        area.go(&orders);
        travel.decide(&world, secs(0.0));
        assert_eq!(orders.pick_radius(), None);
        assert!(orders.polygon().is_none());
        moved(&mut world, 95.0, 0.0);
        travel.decide(&world, secs(5.0));
        assert_eq!(orders.pick_radius(), Some(2.5));
        assert_eq!(orders.polygon(), area.polygon);
        let active = crate::loot::PickArea::active(&world, Some(&orders));
        let at = |x| Position { x, y: 7.0, z: 0.0 };
        assert!(active.permits(at(95.0), at(125.0), Some(30.0)));
        assert!(!active.permits(at(95.0), at(125.0), Some(29.0)));
        assert!(!active.permits(at(130.0), at(126.0), None));
        let unknown = crate::loot::PickArea::active(&World::new(), Some(&orders));
        assert!(!unknown.permits(at(100.0), at(100.0), None));
        area.x += 100.0;
        area.pick_radius = Some(12.0);
        area.go(&orders);
        orders.stop();
        travel.decide(&world, secs(6.0));
        assert_eq!(orders.pick_radius(), Some(2.5));
        assert_eq!(orders.polygon(), area.polygon);
        orders.go_and_hunt(Goal::Place { x, y }, 15.0);
        travel.decide(&world, secs(7.0));
        assert_eq!(orders.pick_radius(), None);
        assert!(orders.polygon().is_none());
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
        assert_eq!(travel.used, vec![(1, 2), (2, 1)]);
    }

    /// A river at the frame's x 300: no way leads over it.
    struct River;

    impl crate::route::WayFinder for River {
        fn way(&mut self, _frame: &str, from: Position, to: Waypoint) -> Found {
            if (from.x < 300.0) != (to.x < 300.0) {
                Found::NoWay
            } else {
                Found::Way(vec![to])
            }
        }
    }

    #[test]
    fn no_way_does_not_tour_the_towns() {
        use crate::gates::{GateLink, GatePoint};
        struct Islands;
        impl crate::route::WayFinder for Islands {
            fn way(&mut self, _: &str, _: Position, _: Waypoint) -> Found {
                Found::NoWay
            }
        }
        let points = (1..=3)
            .map(|id| {
                let stand = game(f32::from(id - 1) * 10_000.0, 0.0);
                GatePoint {
                    id,
                    stand,
                    arrive: stand,
                }
            })
            .collect();
        let links = [(1, 2), (2, 1), (2, 3), (3, 2), (3, 1)]
            .into_iter()
            .map(|(from, to)| GateLink {
                from,
                to,
                fee: 0,
                levels: None,
            })
            .collect();
        let orders = Orders::new();
        let mut travel = Travel::new(orders.clone())
            .finding(Finder::new(Islands))
            .with_gates(Gates::new(points, links));
        let mut world = world_at(0.0, 0.0);
        world.apply(&GameEvent::Speed(50.0));
        let (x, y) = game(30_000.0, -50_000.0);
        orders.go(Goal::Place { x, y });
        let mut visited = vec![1];
        for tick in 0..20 {
            if let Some(action) = travel.decide(&world, secs(tick as f32)) {
                let Action::Teleport { gate, to } = action else {
                    panic!("unexpected {action:?}")
                };
                assert_eq!(visited.last(), Some(&gate));
                assert!(!visited.contains(&to), "revisited {to} after {visited:?}");
                visited.push(to);
                let arrival = GameEvent::EnteredWorld {
                    zone: "field".into(),
                    frame: FRAME.into(),
                    position: Position {
                        x: f32::from(to - 1) * 10_000.0,
                        y: 0.0,
                        z: 0.0,
                    },
                };
                world.apply(&arrival);
                travel.on_event(&world, &arrival);
                world.apply(&GameEvent::Speed(50.0));
            }
        }
        assert_eq!(visited, [1, 2, 3]);
        assert_eq!(orders.journey(), Journey::NoWay);
        // A fresh order can use the same gates.
        let (x, y) = game(0.0, 0.0);
        orders.go(Goal::Place { x, y });
        assert_eq!(
            travel.decide(&world, secs(21.0)),
            Some(Action::Teleport { gate: 3, to: 1 })
        );
    }

    #[test]
    fn plain_place_orders_move_an_enabled_hunt_only_on_arrival() {
        let orders = Orders::new();
        let mut hunt = crate::Hunt::any()
            .within_game(10.0, 20.0, 35.0)
            .following(orders.clone());
        let mut travel = Travel::new(orders.clone());
        let world = world_at(100.0, 0.0);
        let (x, y) = game(100.0, 0.0);
        orders.go(Goal::Place { x, y });
        assert_eq!(orders.hunt_area(), None);
        travel.decide(&world, secs(1.0));
        assert_eq!(orders.hunt_area(), Some((x, y, 35.0)));
        assert!(!travel.holds_lane());
        assert_eq!(hunt.decide(&world, secs(2.0)), None);
        assert_eq!(orders.journey(), Journey::Arrived);
    }

    #[test]
    fn place_radius_uses_minimap_units_and_an_explicit_order_wins() {
        let world = world_at(100.0, 0.0);
        let (x, y) = game(100.0, 0.0);
        let goal = Goal::Place { x, y };
        for (hunt, radius) in [
            (crate::Hunt::any(), 30.0),
            (
                crate::Hunt::any().within(
                    Position {
                        x: 0.0,
                        y: 0.0,
                        z: 0.0,
                    },
                    170.0,
                ),
                17.0,
            ),
        ] {
            let orders = Orders::new();
            let _hunt = hunt.following(orders.clone());
            let mut travel = Travel::new(orders.clone());
            orders.go(goal.clone());
            travel.decide(&world, secs(1.0));
            assert_eq!(orders.hunt_area(), Some((x, y, radius)));
            orders.go_and_hunt(goal.clone(), 12.0);
            travel.decide(&world, secs(2.0));
            assert_eq!(orders.hunt_area(), Some((x, y, 12.0)));
            orders.go(Goal::Place { x: x + 100.0, y });
            travel.decide(&world, secs(3.0));
            orders.stop();
            travel.decide(&world, secs(4.0));
            assert_eq!(orders.hunt_area(), Some((x, y, 12.0)));
        }
    }

    #[test]
    fn takes_a_ferry_over_a_river_no_way_leads_over() {
        use crate::gates::{GateLink, GatePoint};
        let orders = Orders::new();
        // A ferry from the frame's (100, 0) over the river to (600, 0).
        let (ax, ay) = game(100.0, 0.0);
        let (bx, by) = game(600.0, 0.0);
        let ferry = crate::gates::Gates::new(
            vec![
                GatePoint {
                    id: 1,
                    stand: (ax, ay),
                    arrive: (ax, ay),
                },
                GatePoint {
                    id: 2,
                    stand: (bx, by),
                    arrive: (bx, by),
                },
            ],
            vec![GateLink {
                from: 1,
                to: 2,
                fee: 0,
                levels: None,
            }],
        );
        let mut travel = Travel::new(orders.clone())
            .finding(Finder::new(River))
            .with_gates(ferry);
        let mut world = world_at(0.0, 0.0);
        world.apply(&GameEvent::Speed(50.0));
        world.apply(&GameEvent::Level(30));
        // Just over the river: walking weighs less than the ferry.
        let (gx, gy) = game(700.0, 0.0);
        orders.go(Goal::Place { x: gx, y: gy });
        assert_eq!(travel.decide(&world, secs(0.0)), None);
        assert_eq!(orders.journey(), Journey::Going);
        // No walk leads there: to the ferry.
        assert_eq!(travel.decide(&world, secs(0.1)), walk(100.0, 0.0));
        moved(&mut world, 100.0, 0.0);
        assert_eq!(
            travel.decide(&world, secs(5.0)),
            Some(Action::Teleport { gate: 1, to: 2 })
        );
        let over = GameEvent::EnteredWorld {
            zone: "field".to_owned(),
            frame: FRAME.to_owned(),
            position: Position {
                x: 600.0,
                y: 0.0,
                z: 0.0,
            },
        };
        world.apply(&over);
        travel.on_event(&world, &over);
        world.apply(&GameEvent::Speed(50.0));
        // Over it, on to the place on foot.
        assert_eq!(travel.decide(&world, secs(10.0)), walk(700.0, 0.0));
    }

    /// A river at the frame's x 300, with a bridge 30,000 to the north.
    struct FarBridge;

    impl crate::route::WayFinder for FarBridge {
        fn way(&mut self, _frame: &str, from: Position, to: Waypoint) -> Found {
            if (from.x < 300.0) != (to.x < 300.0) {
                let bridge = |x| Waypoint {
                    x,
                    z: 30_000.0,
                    y: None,
                };
                Found::Way(vec![bridge(from.x), bridge(to.x), to])
            } else {
                Found::Way(vec![to])
            }
        }
    }

    #[test]
    fn takes_a_ferry_rather_than_a_long_way_round() {
        use crate::gates::{GateLink, GatePoint};
        let orders = Orders::new();
        let (ax, ay) = game(100.0, 0.0);
        let (bx, by) = game(600.0, 0.0);
        let ferry = crate::gates::Gates::new(
            vec![
                GatePoint {
                    id: 1,
                    stand: (ax, ay),
                    arrive: (ax, ay),
                },
                GatePoint {
                    id: 2,
                    stand: (bx, by),
                    arrive: (bx, by),
                },
            ],
            vec![GateLink {
                from: 1,
                to: 2,
                fee: 0,
                levels: None,
            }],
        );
        let mut travel = Travel::new(orders.clone())
            .finding(Finder::new(FarBridge))
            .with_gates(ferry);
        let mut world = world_at(0.0, 0.0);
        world.apply(&GameEvent::Speed(50.0));
        world.apply(&GameEvent::Level(30));
        let (gx, gy) = game(700.0, 0.0);
        orders.go(Goal::Place { x: gx, y: gy });
        // The way found is 60,000 long: to the ferry instead.
        assert_eq!(travel.decide(&world, secs(0.0)), None);
        assert_eq!(travel.decide(&world, secs(0.1)), walk(100.0, 0.0));
    }

    /// A way east that goes back and forth where it starts, forty times,
    /// and on; others straight.
    struct Wiggle;

    impl crate::route::WayFinder for Wiggle {
        fn way(&mut self, _frame: &str, from: Position, to: Waypoint) -> Found {
            if to.x < from.x {
                return Found::Way(vec![to]);
            }
            let mut way: Vec<Waypoint> = (0..40)
                .map(|k| Waypoint {
                    x: from.x,
                    z: if k % 2 == 0 { 10.0 } else { -10.0 },
                    y: None,
                })
                .collect();
            way.push(to);
            Found::Way(way)
        }
    }

    #[test]
    fn takes_a_ferry_when_the_ways_walked_get_no_shorter() {
        use crate::gates::{GateLink, GatePoint};
        let orders = Orders::new();
        let (ax, ay) = game(-1000.0, 0.0);
        let (bx, by) = game(600.0, 0.0);
        let ferry = crate::gates::Gates::new(
            vec![
                GatePoint {
                    id: 1,
                    stand: (ax, ay),
                    arrive: (ax, ay),
                },
                GatePoint {
                    id: 2,
                    stand: (bx, by),
                    arrive: (bx, by),
                },
            ],
            vec![GateLink {
                from: 1,
                to: 2,
                fee: 0,
                levels: None,
            }],
        );
        let mut travel = Travel::new(orders.clone())
            .finding(Finder::new(Wiggle))
            .with_gates(ferry);
        let mut world = world_at(0.0, 0.0);
        world.apply(&GameEvent::Speed(50.0));
        world.apply(&GameEvent::Level(30));
        let (gx, gy) = game(700.0, 0.0);
        orders.go(Goal::Place { x: gx, y: gy });
        // The ground ends 300 east: each way found from there goes back and
        // forth and ends where the last did. The way walked gets no shorter
        // than at the first stop: after the patience, to the ferry.
        let mut to_ferry = None;
        for k in 0..120 {
            let at = secs(k as f32 * 5.0);
            if let Some(Action::MoveTo(p)) = travel.decide(&world, at) {
                if p.x < -900.0 {
                    to_ferry = Some(at);
                    break;
                }
                moved(&mut world, p.x.min(300.0), p.z);
            }
        }
        let at = to_ferry.expect("the ferry was not gone to");
        // The first stop, after forty points walked one in five seconds.
        let stop = secs(200.0);
        assert!(
            at >= stop + PROGRESS_PATIENCE && at <= stop + PROGRESS_PATIENCE + secs(20.0),
            "{at:?}"
        );
    }

    #[test]
    fn says_no_way_leads_there_when_no_teleport_does_either() {
        let orders = Orders::new();
        let mut travel = Travel::new(orders.clone()).finding(Finder::new(River));
        let world = world_at(0.0, 0.0);
        let (gx, gy) = game(700.0, 0.0);
        orders.go(Goal::Place { x: gx, y: gy });
        assert_eq!(travel.decide(&world, secs(0.0)), None);
        assert_eq!(orders.journey(), Journey::NoWay);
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
        // Refused, as by a client that is loading: asked again in a while,
        // and the link is left out only when it is refused every time.
        let refused = GameEvent::TeleportRefused {
            reason: "no".to_owned(),
        };
        let mut at = secs(0.0);
        for _ in 1..TELEPORT_REFUSALS {
            travel.on_event(&world, &refused);
            assert_eq!(travel.decide(&world, at + secs(1.0)), None);
            at += secs(1.0) + TELEPORT_RETRY;
            assert_eq!(
                travel.decide(&world, at),
                Some(Action::Teleport { gate: 1, to: 2 })
            );
        }
        travel.on_event(&world, &refused);
        assert_eq!(
            travel.decide(&world, at + secs(1.0)),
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
        assert!(travel.holds_lane());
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
    fn dungeon_trip_is_bound_to_the_selected_region() {
        let orders = Orders::new();
        let mut travel = Travel::new(orders.clone());
        let mut world = world_at(0., 0.);
        let goal = Goal::Dungeon {
            region: 32773,
            x: -70.,
            z: 125.,
        };
        orders.go(goal.clone());
        assert_eq!(travel.decide(&world, secs(0.)), None);
        assert_eq!(orders.journey(), Journey::Stopped);
        world.apply(&GameEvent::EnteredWorld {
            zone: "dungeon/32773".into(),
            frame: "dungeon/32773".into(),
            position: Position {
                x: 0.,
                y: 0.,
                z: 0.,
            },
        });
        orders.go(goal);
        assert_eq!(travel.decide(&world, secs(1.)), walk(-70., 125.));
        moved(&mut world, -70., 125.);
        travel.decide(&world, secs(2.));
        assert_eq!(orders.journey(), Journey::Arrived);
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
        assert_eq!(orders.hunt_area(), None);
        // With no hunt a lower-priority route must not take us away.
        assert!(travel.holds_lane());
        orders.stop();
        travel.decide(&world, secs(4.0));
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
        assert!(travel.holds_lane());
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
