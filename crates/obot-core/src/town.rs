//! Going to town: when the character runs low on what it should carry, or
//! its bag fills up, it uses a return scroll, walks to an NPC, sells,
//! repairs and buys, and then lets the other behaviours go on.
//!
//! It does not walk back by itself: a route does that, or a hunt that
//! was given an area, in a straight line.
//!
//! The walk to the NPC goes by a found way when the behaviour was given
//! a way-finder, and straight otherwise.
//!
//! What it needs to be told, because the game does not tell it: which
//! items are return scrolls, and what to keep in stock. It goes only by
//! scroll: a character without one stays where it is.
//!
//! The waits here are oBot's own choices.

use std::collections::BTreeSet;
use std::time::Duration;

use crate::behaviour::{Behaviour, Lane};
use crate::link::{Action, GameEvent};
use crate::route::{Finder, Found, Leg, Trip, Waypoint, WAY_PATIENCE};
use crate::world::{EntityKind, Position, World};

/// How long the walk to an NPC in view may take before the character
/// trades where it stands.
pub const WALK_PATIENCE: Duration = Duration::from_secs(120);

/// How long an answer to one request is waited for.
pub const ANSWER_WITHIN: Duration = Duration::from_secs(5);

/// How long the arrival is waited for after a scroll was accepted: a
/// scroll takes its time before it moves the character.
pub const SCROLL_PATIENCE: Duration = Duration::from_secs(120);

/// How long the NPC is looked for after the arrival before the character
/// trades where it stands.
pub const NPC_PATIENCE: Duration = Duration::from_secs(15);

/// How close to the NPC the character walks.
pub const NPC_NEAR: f32 = 10.0;

/// How long to wait before asking a walk again that the world does not
/// show.
const WALK_RETRY: Duration = Duration::from_secs(5);

/// How long after a visit, or after a try that came to nothing, no other
/// is started.
pub const REST: Duration = Duration::from_secs(60);

/// How long no other visit is started after one that left the character
/// still short: more visits would not help it.
pub const LONG_REST: Duration = Duration::from_secs(600);

/// How many times a scroll that the game refuses is tried.
const SCROLL_TRIES: u32 = 3;

/// One item to keep in stock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stock {
    /// The item's id in the game's item table.
    pub item: i64,
    /// Fewer than this starts a visit.
    pub at_least: u32,
    /// A visit buys up to this many.
    pub up_to: u32,
}

/// What the behaviour is doing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Stage {
    /// Nothing: the other behaviours act.
    Idle,
    /// A scroll was asked or is working; the character stands.
    Leaving,
    /// In town, on the way to the NPC.
    Walking,
    /// Selling, repairing and buying.
    Trading,
}

/// What a request in town is waiting on.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Wait {
    Scroll,
    Sale(i64),
    Repair,
    Buy(i64),
}

/// The town behaviour. See the module text.
#[derive(Debug)]
pub struct Town {
    scrolls: BTreeSet<i64>,
    stock: Vec<Stock>,
    sell: BTreeSet<i64>,
    max_stacks: Option<usize>,
    /// A visit when a worn item has less than this share of its durability.
    worn_below: Option<u32>,
    repair: bool,
    npc: Option<String>,

    stage: Stage,
    /// When the stage began.
    since: Duration,
    /// The request waited on, and when it was sent.
    waiting: Option<(Wait, Duration)>,
    /// What the game said since the last decision.
    heard: Vec<GameEvent>,
    /// The bag was told at least once.
    bag_known: bool,
    /// The scroll was accepted and is working.
    scroll_working: bool,
    scroll_tries: u32,
    /// Done in this visit, so that nothing is asked twice.
    repaired: bool,
    bought: BTreeSet<i64>,
    unsold: BTreeSet<i64>,
    /// The bag slots sold from in this visit. The bag is told again a
    /// moment after a sale; until then it still shows the stack, which is
    /// not offered again.
    sold: BTreeSet<u8>,
    /// When the walk to the NPC was last asked.
    walked_at: Option<Duration>,
    finder: Option<Finder>,
    /// The found way to the NPC being walked, and whether one was looked
    /// for in this visit.
    trip: Option<Trip>,
    way_asked: bool,
    /// Since when the way to the NPC is being looked for.
    looking: Option<Duration>,
    /// No visit starts before this.
    rest_until: Option<Duration>,
    visits: u32,
    /// A visit ended and whether it helped was not looked at yet.
    just_visited: bool,
}

impl Default for Town {
    fn default() -> Self {
        Town::new()
    }
}

fn flat_distance(a: Position, b: Position) -> f32 {
    ((a.x - b.x).powi(2) + (a.z - b.z).powi(2)).sqrt()
}

impl Town {
    /// A town behaviour that knows no scroll and keeps nothing in stock:
    /// it does nothing until it is told more.
    pub fn new() -> Self {
        Town {
            scrolls: BTreeSet::new(),
            stock: Vec::new(),
            sell: BTreeSet::new(),
            max_stacks: None,
            worn_below: None,
            repair: false,
            npc: None,
            stage: Stage::Idle,
            since: Duration::ZERO,
            waiting: None,
            heard: Vec::new(),
            bag_known: false,
            scroll_working: false,
            scroll_tries: 0,
            repaired: false,
            bought: BTreeSet::new(),
            unsold: BTreeSet::new(),
            sold: BTreeSet::new(),
            walked_at: None,
            finder: None,
            trip: None,
            way_asked: false,
            looking: None,
            rest_until: None,
            visits: 0,
            just_visited: false,
        }
    }

    /// The ids, in the game's item table, of the return scrolls.
    pub fn with_scrolls(mut self, ids: impl IntoIterator<Item = i64>) -> Self {
        self.scrolls = ids.into_iter().collect();
        self
    }

    /// Keeps an item in stock.
    pub fn with_stock(mut self, stock: Stock) -> Self {
        self.stock.push(stock);
        self
    }

    /// Sells the items of these ids at each visit.
    pub fn selling(mut self, ids: impl IntoIterator<Item = i64>) -> Self {
        self.sell.extend(ids);
        self
    }

    /// Starts a visit when a worn item has less than this share of its
    /// durability left, in percent.
    pub fn when_worn_below(mut self, percent: u32) -> Self {
        self.worn_below = Some(percent);
        self
    }

    /// Starts a visit when the bag holds this many stacks or more.
    pub fn when_stacks(mut self, stacks: usize) -> Self {
        self.max_stacks = Some(stacks);
        self
    }

    /// Has everything repaired at each visit.
    pub fn repairing(mut self) -> Self {
        self.repair = true;
        self
    }

    /// Walks to the NPC of this name before trading.
    pub fn at_npc(mut self, name: &str) -> Self {
        self.npc = Some(name.to_owned());
        self
    }

    /// Walks to the NPC by the ways this finder finds.
    pub fn finding(mut self, finder: Finder) -> Self {
        self.finder = Some(finder);
        self
    }

    /// What it is doing.
    pub fn stage(&self) -> Stage {
        self.stage
    }

    /// How many visits it has finished.
    pub fn visits(&self) -> u32 {
        self.visits
    }

    fn count(world: &World, item: i64) -> u32 {
        world
            .inventory()
            .filter(|(_, stack)| stack.item_id == item)
            .map(|(_, stack)| stack.quantity)
            .sum()
    }

    /// Whether the character is short of something, or its bag is full
    /// enough.
    fn short(&self, world: &World) -> bool {
        self.stock
            .iter()
            .any(|s| Self::count(world, s.item) < s.at_least)
            || self
                .max_stacks
                .is_some_and(|most| world.inventory().count() >= most)
            || self
                .worn_below
                .is_some_and(|below| world.most_worn().is_some_and(|(_, left)| left < below))
    }

    fn enter(&mut self, stage: Stage, now: Duration) {
        self.stage = stage;
        self.since = now;
        self.waiting = None;
        self.walked_at = None;
        self.trip = None;
        self.way_asked = false;
        self.looking = None;
    }

    fn rest(&mut self, how_long: Duration, now: Duration) {
        self.rest_until = Some(now + how_long);
        self.scroll_working = false;
        self.scroll_tries = 0;
        self.enter(Stage::Idle, now);
    }

    fn ask(&mut self, wait: Wait, action: Action, now: Duration) -> Option<Action> {
        self.waiting = Some((wait, now));
        Some(action)
    }

    /// Takes in what the game said. Returns whether the character arrived
    /// somewhere.
    fn listen(&mut self) -> bool {
        let mut arrived = false;
        for event in std::mem::take(&mut self.heard) {
            let waiting = self.waiting.map(|(wait, _)| wait);
            match (event, waiting) {
                (GameEvent::EnteredWorld { .. }, _) => arrived = true,
                (GameEvent::ItemUsed { .. }, Some(Wait::Scroll)) => {
                    self.scroll_working = true;
                    self.waiting = None;
                }
                (GameEvent::ItemUseRefused { .. }, Some(Wait::Scroll)) => {
                    self.scroll_tries += 1;
                    self.waiting = None;
                }
                (GameEvent::Sold { slot, .. }, Some(Wait::Sale(_))) => {
                    self.sold.extend(slot);
                    self.waiting = None;
                }
                (GameEvent::SellRefused { .. }, Some(Wait::Sale(item))) => {
                    self.unsold.insert(item);
                    self.waiting = None;
                }
                (
                    GameEvent::Repaired { .. } | GameEvent::RepairRefused { .. },
                    Some(Wait::Repair),
                ) => self.waiting = None,
                (GameEvent::Bought { .. } | GameEvent::BuyRefused { .. }, Some(Wait::Buy(_))) => {
                    self.waiting = None;
                }
                _ => {}
            }
        }
        arrived
    }

    fn leave(&mut self, world: &World, now: Duration) -> Option<Action> {
        if self.scroll_working {
            if now.saturating_sub(self.since) >= SCROLL_PATIENCE {
                self.rest(REST, now);
            }
            return None;
        }
        if let Some((_, at)) = self.waiting {
            if now.saturating_sub(at) < ANSWER_WITHIN {
                return None;
            }
            self.scroll_tries += 1;
            self.waiting = None;
        }
        let slot = world
            .inventory()
            .find(|(_, stack)| self.scrolls.contains(&stack.item_id))
            .map(|(slot, _)| slot);
        match slot {
            Some(slot) if self.scroll_tries < SCROLL_TRIES => {
                // The wait for the arrival counts from the last ask.
                self.since = now;
                self.ask(Wait::Scroll, Action::UseItem { slot }, now)
            }
            _ => {
                self.rest(REST, now);
                None
            }
        }
    }

    fn walk(&mut self, world: &World, me: Position, now: Duration) -> Option<Action> {
        let wanted = self.npc.as_deref();
        let npc = world.entities().find(|e| {
            e.kind == EntityKind::Npc
                && wanted.is_some_and(|name| {
                    e.name
                        .as_deref()
                        .is_some_and(|n| n.eq_ignore_ascii_case(name))
                })
        });
        let Some(npc) = npc else {
            // No NPC was named, or it is not in view: trade here.
            if wanted.is_none() || now.saturating_sub(self.since) >= NPC_PATIENCE {
                self.enter(Stage::Trading, now);
            }
            return None;
        };
        if flat_distance(me, npc.position) <= NPC_NEAR
            || now.saturating_sub(self.since) >= WALK_PATIENCE
        {
            self.enter(Stage::Trading, now);
            return None;
        }
        if let (Some(finder), false) = (&self.finder, self.way_asked) {
            let to = Waypoint {
                x: npc.position.x,
                z: npc.position.z,
                y: None,
            };
            match finder.way(world.frame(), me, to) {
                Found::Looking => {
                    // It stands while the way is looked for, a while;
                    // then it walks straight until the way is found.
                    let since = *self.looking.get_or_insert(now);
                    if now.saturating_sub(since) < WAY_PATIENCE {
                        return None;
                    }
                }
                found => {
                    self.way_asked = true;
                    self.looking = None;
                    self.trip = found.into_way().map(Trip::found);
                }
            }
        }
        if let Some(trip) = &mut self.trip {
            match trip.step(world, me, now) {
                Leg::Walk(action) => return Some(action),
                Leg::Wait => return None,
                // At the NPC's own place, or stopped on the way: the
                // straight walk below takes over.
                Leg::Done | Leg::Stuck => self.trip = None,
            }
        }
        let shown = world
            .destination()
            .is_some_and(|d| flat_distance(d, npc.position) <= 1.0);
        let due = self
            .walked_at
            .is_none_or(|at| !shown && now.saturating_sub(at) >= WALK_RETRY);
        if !due {
            return None;
        }
        self.walked_at = Some(now);
        Some(Action::MoveTo(Position {
            x: npc.position.x,
            y: me.y,
            z: npc.position.z,
        }))
    }

    fn trade(&mut self, world: &World, now: Duration) -> Option<Action> {
        if let Some((wait, at)) = self.waiting {
            if now.saturating_sub(at) < ANSWER_WITHIN {
                return None;
            }
            // No answer: do not ask the same again in this visit.
            match wait {
                Wait::Sale(item) => {
                    self.unsold.insert(item);
                }
                Wait::Buy(_) | Wait::Repair | Wait::Scroll => {}
            }
            self.waiting = None;
        }
        let for_sale = world.inventory().find(|(slot, stack)| {
            self.sell.contains(&stack.item_id)
                && !self.unsold.contains(&stack.item_id)
                && !self.sold.contains(slot)
        });
        if let Some((slot, stack)) = for_sale {
            let sale = Action::Sell {
                slot,
                quantity: stack.quantity,
            };
            return self.ask(Wait::Sale(stack.item_id), sale, now);
        }
        if self.repair && !self.repaired {
            self.repaired = true;
            return self.ask(Wait::Repair, Action::RepairAll, now);
        }
        let wanted = self
            .stock
            .iter()
            .copied()
            .find(|s| !self.bought.contains(&s.item) && Self::count(world, s.item) < s.up_to);
        if let Some(stock) = wanted {
            self.bought.insert(stock.item);
            let buy = Action::Buy {
                item: stock.item,
                quantity: stock.up_to - Self::count(world, stock.item),
            };
            return self.ask(Wait::Buy(stock.item), buy, now);
        }
        // Done. Whether the visit helped shows once the bag is told again;
        // until then nothing new is started.
        self.visits += 1;
        self.just_visited = true;
        self.repaired = false;
        self.bought.clear();
        self.unsold.clear();
        self.sold.clear();
        self.rest(REST, now);
        None
    }
}

impl Behaviour for Town {
    fn name(&self) -> &str {
        "town"
    }

    fn lane(&self) -> Lane {
        Lane::Body
    }

    fn priority(&self) -> i32 {
        30
    }

    fn on_event(&mut self, _world: &World, event: &GameEvent) {
        match event {
            GameEvent::Inventory(_) => self.bag_known = true,
            GameEvent::EnteredWorld { .. }
            | GameEvent::ItemUsed { .. }
            | GameEvent::ItemUseRefused { .. }
            | GameEvent::Sold { .. }
            | GameEvent::SellRefused { .. }
            | GameEvent::Repaired { .. }
            | GameEvent::RepairRefused { .. }
            | GameEvent::Bought { .. }
            | GameEvent::BuyRefused { .. }
                if self.stage != Stage::Idle =>
            {
                self.heard.push(event.clone());
            }
            _ => {}
        }
    }

    fn holds_lane(&self) -> bool {
        self.stage != Stage::Idle
    }

    fn decide(&mut self, world: &World, now: Duration) -> Option<Action> {
        let me = world.position()?;
        // The dead go nowhere.
        if world.health().is_some_and(|h| h.current == 0) {
            if self.stage != Stage::Idle {
                self.rest(REST, now);
            }
            return None;
        }
        let arrived = self.listen();
        match self.stage {
            Stage::Idle => {
                let rested = self.rest_until.is_none_or(|until| now >= until);
                if !(rested && self.bag_known) {
                    return None;
                }
                let short = self.short(world);
                if self.just_visited {
                    self.just_visited = false;
                    if short {
                        // Still short after a visit: another would not
                        // help soon.
                        self.rest(LONG_REST, now);
                        return None;
                    }
                }
                if !short {
                    return None;
                }
                self.enter(Stage::Leaving, now);
                self.leave(world, now)
            }
            Stage::Leaving if arrived => {
                self.scroll_working = false;
                self.scroll_tries = 0;
                self.enter(Stage::Walking, now);
                None
            }
            Stage::Leaving => self.leave(world, now),
            Stage::Walking => self.walk(world, me, now),
            Stage::Trading => self.trade(world, now),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::RepairRefusal;
    use crate::world::{EntityId, Gauge, ItemStack};

    const POTION: i64 = 4;
    const SCROLL: i64 = 61;
    const JUNK: i64 = 900;

    fn secs(s: f32) -> Duration {
        Duration::from_secs_f32(s)
    }

    fn at(x: f32, z: f32) -> Position {
        Position { x, y: 5.0, z }
    }

    fn entered(x: f32, z: f32) -> GameEvent {
        GameEvent::EnteredWorld {
            zone: "field".to_owned(),
            frame: String::new(),
            position: at(x, z),
        }
    }

    fn bag(stacks: &[(u8, i64, u32)]) -> GameEvent {
        GameEvent::Inventory(
            stacks
                .iter()
                .map(|&(slot, item_id, quantity)| (slot, ItemStack { item_id, quantity }))
                .collect(),
        )
    }

    /// Applies an event to the world and tells the behaviour, as the engine
    /// does.
    fn tell(world: &mut World, town: &mut Town, event: GameEvent) {
        world.apply(&event);
        town.on_event(world, &event);
    }

    fn start(stacks: &[(u8, i64, u32)]) -> (World, Town) {
        let mut world = World::new();
        let mut town = Town::new()
            .with_scrolls([SCROLL])
            .with_stock(Stock {
                item: POTION,
                at_least: 5,
                up_to: 50,
            })
            .selling([JUNK])
            .repairing();
        for event in [
            GameEvent::Connected,
            entered(500.0, 500.0),
            GameEvent::Health(Gauge {
                current: 100,
                max: 100,
            }),
            bag(stacks),
        ] {
            tell(&mut world, &mut town, event);
        }
        (world, town)
    }

    #[test]
    fn stays_out_of_the_way_while_the_character_has_enough() {
        let (world, mut town) = start(&[(0, POTION, 5), (1, SCROLL, 1)]);
        assert_eq!(town.decide(&world, secs(0.0)), None);
        assert!(!town.holds_lane());
        // Before the bag is known it does not take it for empty.
        let mut unknown = Town::new().with_scrolls([SCROLL]).with_stock(Stock {
            item: POTION,
            at_least: 5,
            up_to: 50,
        });
        let mut world = World::new();
        tell(&mut world, &mut unknown, GameEvent::Connected);
        tell(&mut world, &mut unknown, entered(0.0, 0.0));
        assert_eq!(unknown.decide(&world, secs(0.0)), None);
        assert_eq!(unknown.stage(), Stage::Idle);
    }

    #[test]
    fn goes_when_a_worn_item_is_worn_down() {
        let (mut world, town) = start(&[(0, POTION, 5), (1, SCROLL, 1)]);
        let mut town = town.when_worn_below(25);
        let worn = |slot, current| crate::link::Durability {
            slot,
            current,
            max: 40,
        };
        tell(
            &mut world,
            &mut town,
            GameEvent::WornDurability(vec![worn(1, 30), worn(6, 11)]),
        );
        // 11 of 40 is 27 %: enough.
        assert_eq!(town.decide(&world, secs(0.0)), None);
        tell(
            &mut world,
            &mut town,
            GameEvent::DurabilityChanged {
                slot: 6,
                current: 9,
            },
        );
        // 9 of 40 is 22 %: the scroll.
        assert_eq!(
            town.decide(&world, secs(1.0)),
            Some(Action::UseItem { slot: 1 })
        );
    }

    #[test]
    fn a_whole_visit() {
        let (mut world, mut town) = start(&[(0, POTION, 4), (1, SCROLL, 2), (2, JUNK, 3)]);
        // Short of potions: the scroll.
        assert_eq!(
            town.decide(&world, secs(0.0)),
            Some(Action::UseItem { slot: 1 })
        );
        assert!(town.holds_lane());
        tell(&mut world, &mut town, GameEvent::ItemUsed { slot: Some(1) });
        // It works for a while: the character stands.
        assert_eq!(town.decide(&world, secs(1.0)), None);
        assert_eq!(town.decide(&world, secs(29.0)), None);
        assert_eq!(town.stage(), Stage::Leaving);

        // In town. No NPC was named: trade here.
        tell(&mut world, &mut town, entered(0.0, 0.0));
        assert_eq!(town.decide(&world, secs(30.0)), None);
        assert_eq!(town.decide(&world, secs(30.1)), None);
        assert_eq!(town.stage(), Stage::Trading);
        assert_eq!(
            town.decide(&world, secs(30.2)),
            Some(Action::Sell {
                slot: 2,
                quantity: 3
            })
        );
        // One request at a time.
        assert_eq!(town.decide(&world, secs(30.3)), None);
        tell(
            &mut world,
            &mut town,
            GameEvent::Sold {
                slot: Some(2),
                gold: Some(30),
            },
        );
        // The bag still shows the stack sold: it is not offered again.
        assert_eq!(town.decide(&world, secs(30.4)), Some(Action::RepairAll));
        tell(
            &mut world,
            &mut town,
            bag(&[(0, POTION, 4), (1, SCROLL, 1)]),
        );
        tell(
            &mut world,
            &mut town,
            GameEvent::RepairRefused {
                reason: RepairRefusal::NothingToRepair,
            },
        );
        assert_eq!(
            town.decide(&world, secs(30.5)),
            Some(Action::Buy {
                item: POTION,
                quantity: 46
            })
        );
        tell(
            &mut world,
            &mut town,
            GameEvent::Bought {
                item: POTION,
                quantity: 46,
            },
        );
        // Done, even before the bag is told again: nothing is bought twice.
        assert_eq!(town.decide(&world, secs(30.6)), None);
        assert_eq!(town.stage(), Stage::Idle);
        assert_eq!(town.visits(), 1);
        assert!(!town.holds_lane());
        tell(
            &mut world,
            &mut town,
            bag(&[(0, POTION, 50), (1, SCROLL, 1)]),
        );
        assert_eq!(town.decide(&world, secs(200.0)), None);
        assert_eq!(town.stage(), Stage::Idle);
    }

    #[test]
    fn walks_to_the_npc_it_was_named() {
        let (mut world, town) = start(&[(0, POTION, 0), (1, SCROLL, 1)]);
        let mut town = town.at_npc("Herbalist");
        town.decide(&world, secs(0.0));
        tell(&mut world, &mut town, GameEvent::ItemUsed { slot: Some(1) });
        tell(&mut world, &mut town, entered(0.0, 0.0));
        assert_eq!(town.decide(&world, secs(30.0)), None);
        assert_eq!(town.stage(), Stage::Walking);
        // Not in view yet.
        assert_eq!(town.decide(&world, secs(31.0)), None);
        let npc = EntityId::object(77);
        tell(
            &mut world,
            &mut town,
            GameEvent::EntityAppeared {
                id: npc,
                kind: EntityKind::Npc,
                position: at(40.0, 0.0),
            },
        );
        tell(
            &mut world,
            &mut town,
            GameEvent::EntityNamed {
                id: npc,
                name: "herbalist".to_owned(),
            },
        );
        assert_eq!(
            town.decide(&world, secs(32.0)),
            Some(Action::MoveTo(at(40.0, 0.0)))
        );
        // Asked once while the world does not say otherwise for a while.
        assert_eq!(town.decide(&world, secs(33.0)), None);
        tell(
            &mut world,
            &mut town,
            GameEvent::SelfMoved {
                position: at(33.0, 0.0),
            },
        );
        assert_eq!(town.decide(&world, secs(34.0)), None);
        assert_eq!(town.stage(), Stage::Trading);
    }

    #[test]
    fn trades_where_it_stands_when_the_npc_does_not_show() {
        let (mut world, town) = start(&[(0, POTION, 0), (1, SCROLL, 1)]);
        let mut town = town.at_npc("Herbalist");
        town.decide(&world, secs(0.0));
        tell(&mut world, &mut town, GameEvent::ItemUsed { slot: Some(1) });
        tell(&mut world, &mut town, entered(0.0, 0.0));
        town.decide(&world, secs(30.0));
        assert_eq!(town.decide(&world, secs(44.0)), None);
        assert_eq!(town.stage(), Stage::Walking);
        assert_eq!(town.decide(&world, secs(45.1)), None);
        assert_eq!(town.stage(), Stage::Trading);
    }

    #[test]
    fn without_a_scroll_it_stays() {
        let (world, mut town) = start(&[(0, POTION, 1)]);
        assert_eq!(town.decide(&world, secs(0.0)), None);
        assert_eq!(town.stage(), Stage::Idle);
        assert!(!town.holds_lane());
        // And does not try again at once.
        assert_eq!(town.decide(&world, secs(10.0)), None);
    }

    #[test]
    fn a_scroll_the_game_refuses_is_given_up_after_some_tries() {
        let (mut world, mut town) = start(&[(0, POTION, 1), (1, SCROLL, 1)]);
        let mut now = 0.0;
        for _ in 0..3 {
            assert_eq!(
                town.decide(&world, secs(now)),
                Some(Action::UseItem { slot: 1 })
            );
            tell(
                &mut world,
                &mut town,
                GameEvent::ItemUseRefused {
                    slot: Some(1),
                    reason: "no".to_owned(),
                },
            );
            now += 1.0;
        }
        assert_eq!(town.decide(&world, secs(now)), None);
        assert_eq!(town.stage(), Stage::Idle);
    }

    #[test]
    fn a_scroll_that_never_arrives_is_given_up() {
        let (mut world, mut town) = start(&[(0, POTION, 1), (1, SCROLL, 1)]);
        town.decide(&world, secs(0.0));
        tell(&mut world, &mut town, GameEvent::ItemUsed { slot: Some(1) });
        assert_eq!(town.decide(&world, secs(119.0)), None);
        assert_eq!(town.stage(), Stage::Leaving);
        assert_eq!(town.decide(&world, secs(120.0)), None);
        assert_eq!(town.stage(), Stage::Idle);
    }

    #[test]
    fn a_visit_that_did_not_help_is_not_repeated_soon() {
        let (mut world, mut town) = start(&[(0, POTION, 1), (1, SCROLL, 5)]);
        town.repair = false;
        town.decide(&world, secs(0.0));
        tell(&mut world, &mut town, GameEvent::ItemUsed { slot: Some(1) });
        tell(&mut world, &mut town, entered(0.0, 0.0));
        town.decide(&world, secs(30.0));
        town.decide(&world, secs(30.1));
        assert_eq!(
            town.decide(&world, secs(30.2)),
            Some(Action::Buy {
                item: POTION,
                quantity: 49
            })
        );
        tell(
            &mut world,
            &mut town,
            GameEvent::BuyRefused {
                item: Some(POTION),
                reason: "insufficient gold".to_owned(),
            },
        );
        assert_eq!(town.decide(&world, secs(30.3)), None);
        assert_eq!(town.visits(), 1);
        // Rested, and still short: no scroll is spent on it.
        assert_eq!(town.decide(&world, secs(100.0)), None);
        assert_eq!(town.stage(), Stage::Idle);
        assert_eq!(town.decide(&world, secs(600.0)), None);
        // Much later it tries again.
        assert_eq!(
            town.decide(&world, secs(701.0)),
            Some(Action::UseItem { slot: 1 })
        );
    }

    /// A finder that gives one way, once.
    struct OneWay(Option<Vec<Waypoint>>);

    impl crate::route::WayFinder for OneWay {
        fn way(&mut self, _frame: &str, _from: Position, _to: Waypoint) -> Found {
            self.0.take().into()
        }
    }

    /// A finder still looking the first time it is asked.
    struct LookingOnce(bool, Vec<Waypoint>);

    impl crate::route::WayFinder for LookingOnce {
        fn way(&mut self, _frame: &str, _from: Position, _to: Waypoint) -> Found {
            if std::mem::take(&mut self.0) {
                Found::Looking
            } else {
                Found::Way(self.1.clone())
            }
        }
    }

    #[test]
    fn stands_while_its_way_to_the_npc_is_looked_for() {
        let (mut world, town) = start(&[(0, POTION, 0), (1, SCROLL, 1)]);
        let way = vec![
            Waypoint {
                x: 40.0,
                z: 40.0,
                y: None,
            },
            Waypoint {
                x: 80.0,
                z: 0.0,
                y: None,
            },
        ];
        let finder = Finder::new(LookingOnce(true, way));
        let mut town = town.at_npc("Smith").finding(finder);
        town.decide(&world, secs(0.0));
        tell(&mut world, &mut town, GameEvent::ItemUsed { slot: Some(1) });
        tell(&mut world, &mut town, entered(0.0, 0.0));
        assert_eq!(town.decide(&world, secs(30.0)), None);
        let npc = EntityId::object(77);
        tell(
            &mut world,
            &mut town,
            GameEvent::EntityAppeared {
                id: npc,
                kind: EntityKind::Npc,
                position: at(80.0, 0.0),
            },
        );
        tell(
            &mut world,
            &mut town,
            GameEvent::EntityNamed {
                id: npc,
                name: "Smith".to_owned(),
            },
        );
        assert_eq!(town.decide(&world, secs(31.0)), None);
        assert_eq!(
            town.decide(&world, secs(31.1)),
            Some(Action::MoveTo(at(40.0, 40.0)))
        );
    }

    #[test]
    fn walks_to_the_npc_by_a_found_way() {
        let (mut world, town) = start(&[(0, POTION, 0), (1, SCROLL, 1)]);
        let way = vec![
            Waypoint {
                x: 40.0,
                z: 40.0,
                y: None,
            },
            Waypoint {
                x: 80.0,
                z: 0.0,
                y: None,
            },
        ];
        let mut town = town.at_npc("Smith").finding(Finder::new(OneWay(Some(way))));
        town.decide(&world, secs(0.0));
        tell(&mut world, &mut town, GameEvent::ItemUsed { slot: Some(1) });
        tell(&mut world, &mut town, entered(0.0, 0.0));
        assert_eq!(town.decide(&world, secs(30.0)), None);
        assert_eq!(town.stage(), Stage::Walking);
        let npc = EntityId::object(77);
        tell(
            &mut world,
            &mut town,
            GameEvent::EntityAppeared {
                id: npc,
                kind: EntityKind::Npc,
                position: at(80.0, 0.0),
            },
        );
        tell(
            &mut world,
            &mut town,
            GameEvent::EntityNamed {
                id: npc,
                name: "Smith".to_owned(),
            },
        );
        // The way's first point, not the NPC itself.
        assert_eq!(
            town.decide(&world, secs(31.0)),
            Some(Action::MoveTo(at(40.0, 40.0)))
        );
        tell(
            &mut world,
            &mut town,
            GameEvent::SelfMoved {
                position: at(40.0, 40.0),
            },
        );
        assert_eq!(
            town.decide(&world, secs(35.0)),
            Some(Action::MoveTo(at(80.0, 0.0)))
        );
        tell(
            &mut world,
            &mut town,
            GameEvent::SelfMoved {
                position: at(74.0, 0.0),
            },
        );
        assert_eq!(town.decide(&world, secs(39.0)), None);
        assert_eq!(town.stage(), Stage::Trading);
    }
}
