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
//! Before it sells or buys it has an NPC open its store, as a player does,
//! and closes it when it is done. The game does not say beforehand which
//! NPC has a store: the named one is asked first, then the nearest ones in
//! view, until one opens. When none does it trades where it stands, which
//! an OpenSRO server allowed before it asked for an open store.
//!
//! A repair needs an NPC that repairs, a smith as a rule. An NPC says whether
//! it does when it comes into view ([`GameEvent::NpcOffers`]) and when its
//! store is opened ([`GameEvent::NpcOpened`]). The nearest one that does is
//! gone to. With none in view it goes where the player's game files put one
//! ([`Town::with_smiths_at`]), and without those the stores of the NPCs that
//! did not say are opened to learn it. When none is found, or no worn item
//! is known to need it, the repair is asked for where the character stands:
//! an OpenSRO server up to 0.1.860 grants it anywhere, a later one refuses
//! it, and the visit goes on.
//!
//! What it needs to be told, because the game does not tell it: which
//! items are return scrolls, and what to keep in stock. It goes only by
//! scroll: a character without one stays where it is.
//!
//! The waits here are oBot's own choices.

use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use crate::behaviour::{Behaviour, Lane};
use crate::link::{Action, GameEvent, NpcService};
use crate::place::from_game;
use crate::route::{Finder, Found, Leg, Trip, Waypoint, WAY_PATIENCE};
use crate::world::{Entity, EntityId, EntityKind, Position, World};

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

/// From how far an NPC is asked to open its store when it was not named:
/// well inside the 300 units, height included, of OpenSRO's server
/// (`npcInteractRange` in `npctalk.go`).
pub const NPC_REACH: f32 = 200.0;

/// How many NPCs are asked to open a store in one visit.
const OPEN_TRIES: usize = 6;

/// How long an NPC that repairs is looked for in one visit. The time does
/// not count against the walk to a store.
pub const SMITH_PATIENCE: Duration = Duration::from_secs(90);

/// How far a place where an NPC repairs may be to be walked to: across a
/// town, not to the next one.
pub const SMITH_FAR: f32 = 3000.0;

/// How many NPCs are asked in one visit whether they repair. The next visit
/// goes on with the others.
const SMITH_TRIES: usize = 12;

/// How long to wait before asking a walk again that the world does not
/// show.
const WALK_RETRY: Duration = Duration::from_secs(5);

/// How long a straight walk to an NPC may bring the character no nearer
/// before that NPC is given up: a wall is in the way.
const NO_NEARER: Duration = Duration::from_secs(20);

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
    Open(EntityId),
    Close,
    Sale(i64),
    Repair,
    Buy(i64),
}

/// The store the visit trades at.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Counter {
    /// None was opened yet.
    Shut,
    /// An NPC has it open.
    Open,
    /// No NPC opens one, or it was closed again: trade where the
    /// character stands.
    Without,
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
    counter: Counter,
    /// The NPC that has its store open repairs too.
    repairs_here: bool,
    /// The NPCs that opened no store, or were not reached, in this visit.
    no_store: Vec<EntityId>,
    /// How many of them were asked for a store to trade at, and for a repair.
    store_tries: usize,
    smith_tries: usize,
    /// The NPC being asked or walked to is wanted for the repair.
    for_repair: bool,
    /// Since when an NPC that repairs is being looked for in this visit.
    smith_since: Option<Duration>,
    /// Whether an NPC repairs, for those that said so. Kept from visit to
    /// visit; the ids hold for one connection.
    smiths: HashMap<EntityId, bool>,
    /// The game's X and Y of the places where an NPC repairs.
    smiths_at: Vec<(f32, f32)>,
    /// Of those, the one being walked to, and the ones done with in this
    /// visit.
    heading: Option<usize>,
    been: Vec<usize>,
    /// An NPC that was not named, on the way to it.
    target: Option<EntityId>,
    /// When the character arrived in town.
    in_town: Duration,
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
    /// The nearest a straight walk has come to the NPC, and when.
    nearest: Option<(f32, Duration)>,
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
            counter: Counter::Shut,
            repairs_here: false,
            no_store: Vec::new(),
            store_tries: 0,
            smith_tries: 0,
            for_repair: false,
            smith_since: None,
            smiths: HashMap::new(),
            smiths_at: Vec::new(),
            heading: None,
            been: Vec::new(),
            target: None,
            in_town: Duration::ZERO,
            unsold: BTreeSet::new(),
            sold: BTreeSet::new(),
            walked_at: None,
            finder: None,
            trip: None,
            way_asked: false,
            nearest: None,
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

    /// Has everything repaired at each visit, and starts one when a worn
    /// item is broken.
    pub fn repairing(mut self) -> Self {
        self.repair = true;
        self
    }

    /// Goes to one of these places for a repair, the game's X and Y of
    /// NPCs that repair, when no such NPC is in view.
    pub fn with_smiths_at(mut self, places: impl IntoIterator<Item = (f32, f32)>) -> Self {
        self.smiths_at.extend(places);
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
            || (self.repair && world.most_worn().is_some_and(|(_, left)| left == 0))
    }

    fn enter(&mut self, stage: Stage, now: Duration) {
        self.stage = stage;
        self.since = now;
        self.waiting = None;
        self.walked_at = None;
        self.trip = None;
        self.way_asked = false;
        self.nearest = None;
        self.looking = None;
    }

    fn rest(&mut self, how_long: Duration, now: Duration) {
        self.rest_until = Some(now + how_long);
        self.scroll_working = false;
        self.scroll_tries = 0;
        self.repaired = false;
        self.bought.clear();
        self.unsold.clear();
        self.sold.clear();
        self.counter = Counter::Shut;
        self.repairs_here = false;
        self.no_store.clear();
        self.store_tries = 0;
        self.smith_tries = 0;
        self.for_repair = false;
        self.smith_since = None;
        self.heading = None;
        self.been.clear();
        self.target = None;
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
                (GameEvent::NpcOpened { npc, repairs, .. }, Some(Wait::Open(asked)))
                    if npc == asked =>
                {
                    self.counter = Counter::Open;
                    self.repairs_here = repairs;
                    self.smiths.insert(npc, repairs);
                    if self.for_repair && !repairs {
                        self.smith_tries += 1;
                    }
                    self.waiting = None;
                }
                (GameEvent::NpcRefused { npc, .. }, Some(Wait::Open(asked))) if npc == asked => {
                    self.pass_over(asked);
                    self.waiting = None;
                }
                (GameEvent::NpcClosed, Some(Wait::Close)) => self.waiting = None,
                // The game closed it, or the player did: it is opened again
                // when there is more to trade.
                (GameEvent::NpcClosed, _) if self.counter == Counter::Open => {
                    self.counter = Counter::Shut;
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

    /// The NPC of the name the behaviour was given, when it is in view.
    fn named<'w>(&self, world: &'w World) -> Option<&'w Entity> {
        let wanted = self.npc.as_deref()?;
        world.entities().find(|e| {
            e.kind == EntityKind::Npc
                && e.name
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case(wanted))
        })
    }

    /// The NPC to ask for its store next: the named one, then the nearest
    /// that was not asked yet.
    fn next_store<'w>(&self, world: &'w World, me: Position) -> Option<&'w Entity> {
        let fresh = |e: &&Entity| !self.no_store.contains(&e.id);
        self.named(world).filter(fresh).or_else(|| {
            world
                .entities()
                .filter(|e| e.kind == EntityKind::Npc)
                .filter(fresh)
                .min_by(|a, b| {
                    flat_distance(me, a.position).total_cmp(&flat_distance(me, b.position))
                })
        })
    }

    /// The NPC to go to for the repair next: one known to repair, then the
    /// nearest of those that were not asked yet.
    fn next_smith<'w>(&self, world: &'w World, me: Position) -> Option<&'w Entity> {
        let known = |e: &Entity| self.smiths.get(&e.id).copied();
        world
            .entities()
            .filter(|e| e.kind == EntityKind::Npc)
            .filter(|e| !self.no_store.contains(&e.id) && known(e) != Some(false))
            .min_by(|a, b| {
                let key = |e: &Entity| (known(e).is_none(), flat_distance(me, e.position));
                let (a, b) = (key(a), key(b));
                a.0.cmp(&b.0).then(a.1.total_cmp(&b.1))
            })
    }

    /// Where the place `index` of [`Self::smiths_at`] is in the frame.
    fn smith_place(&self, world: &World, index: usize) -> Option<(f32, f32)> {
        let &(x, y) = self.smiths_at.get(index)?;
        from_game(world.frame(), x, y)
    }

    /// The nearest place where an NPC repairs that is not done with.
    fn next_place(&self, world: &World, me: Position) -> Option<usize> {
        (0..self.smiths_at.len())
            .filter(|index| !self.been.contains(index))
            .filter_map(|index| {
                let (x, z) = self.smith_place(world, index)?;
                let away = (x - me.x).hypot(z - me.z);
                (away <= SMITH_FAR).then_some((index, away))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(index, _)| index)
    }

    /// The walk to an NPC or to a place is over, `reached` or not.
    fn arrive(&mut self, goal: Option<EntityId>, reached: bool, now: Duration) {
        if let (Some(npc), false) = (goal, reached) {
            self.pass_over(npc);
        }
        // A place is looked at once.
        self.been.extend(self.heading.take());
        self.target = None;
        self.enter(Stage::Trading, now);
    }

    /// An NPC opened no store or was not reached: not again in this visit.
    fn pass_over(&mut self, npc: EntityId) {
        self.no_store.push(npc);
        if self.for_repair {
            self.smith_tries += 1;
        } else {
            self.store_tries += 1;
        }
    }

    /// Sees to it that an NPC that repairs has its store open. `Err` is
    /// what to do meanwhile; `Ok`, ask for the repair: there, or where the
    /// character stands when no such NPC was found.
    fn at_smith(
        &mut self,
        world: &World,
        me: Position,
        now: Duration,
    ) -> Result<(), Option<Action>> {
        let since = *self.smith_since.get_or_insert(now);
        let looked = now.saturating_sub(since);
        let found = self.counter == Counter::Open && self.repairs_here;
        let next = if found || looked >= SMITH_PATIENCE || self.smith_tries >= SMITH_TRIES {
            None
        } else {
            let npc = self.next_smith(world, me);
            let sure = npc.is_some_and(|npc| self.smiths.contains_key(&npc.id));
            if let (false, Some(place)) = (sure, self.next_place(world, me)) {
                if self.counter == Counter::Open {
                    self.counter = Counter::Shut;
                    return Err(self.ask(Wait::Close, Action::CloseNpc, now));
                }
                self.for_repair = true;
                self.heading = Some(place);
                self.enter(Stage::Walking, now);
                return Err(None);
            }
            match npc {
                Some(npc) => Some((npc.id, flat_distance(me, npc.position))),
                // The NPCs come into view a moment after the arrival.
                None if now.saturating_sub(self.in_town) < NPC_PATIENCE => return Err(None),
                None => None,
            }
        };
        let Some((npc, away)) = next else {
            self.smith_since = None;
            self.for_repair = false;
            self.in_town += looked;
            return Ok(());
        };
        if self.counter == Counter::Open {
            // One NPC at a time, and none on the walk.
            self.counter = Counter::Shut;
            return Err(self.ask(Wait::Close, Action::CloseNpc, now));
        }
        self.for_repair = true;
        if away <= NPC_REACH {
            let open = Action::OpenNpc {
                npc,
                service: NpcService::Store,
            };
            return Err(self.ask(Wait::Open(npc), open, now));
        }
        self.target = Some(npc);
        self.enter(Stage::Walking, now);
        Err(None)
    }

    /// Sees to it that a store is open before a sale or a buy. `Err` is
    /// what to do meanwhile; `Ok`, go on.
    fn at_counter(
        &mut self,
        world: &World,
        me: Position,
        now: Duration,
    ) -> Result<(), Option<Action>> {
        if self.counter != Counter::Shut {
            return Ok(());
        }
        self.for_repair = false;
        if self.store_tries >= OPEN_TRIES {
            self.counter = Counter::Without;
            return Ok(());
        }
        let Some(npc) = self.next_store(world, me) else {
            // The NPCs come into view a moment after the arrival.
            if now.saturating_sub(self.in_town) < NPC_PATIENCE {
                return Err(None);
            }
            self.counter = Counter::Without;
            return Ok(());
        };
        let (npc, away) = (npc.id, flat_distance(me, npc.position));
        if away <= NPC_REACH {
            let open = Action::OpenNpc {
                npc,
                service: NpcService::Store,
            };
            return Err(self.ask(Wait::Open(npc), open, now));
        }
        if now.saturating_sub(self.in_town) >= WALK_PATIENCE {
            self.counter = Counter::Without;
            return Ok(());
        }
        self.target = Some(npc);
        self.enter(Stage::Walking, now);
        Err(None)
    }

    fn walk(&mut self, world: &World, me: Position, now: Duration) -> Option<Action> {
        if self.heading.is_some()
            && self
                .next_smith(world, me)
                .is_some_and(|npc| self.smiths.contains_key(&npc.id))
        {
            // One that repairs is in view: to that one.
            self.heading = None;
            self.enter(Stage::Trading, now);
            return None;
        }
        let npc = |e: &Entity| (Some(e.id), (e.position.x, e.position.z));
        let (goal, near) = match (self.heading, self.target) {
            (Some(place), _) => {
                let place = self.smith_place(world, place);
                (place.map(|at| (None, at)), NPC_NEAR)
            }
            (None, Some(id)) => (world.entity(id).map(npc), NPC_REACH),
            (None, None) => (self.named(world).map(npc), NPC_NEAR),
        };
        let Some((npc, (x, z))) = goal else {
            // No NPC was named, or it is not in view: trade here, at
            // whichever NPC has a store.
            if self.target.is_some()
                || self.heading.is_some()
                || self.npc.is_none()
                || now.saturating_sub(self.since) >= NPC_PATIENCE
            {
                self.arrive(None, false, now);
            }
            return None;
        };
        let away = (x - me.x).hypot(z - me.z);
        let late = match self.smith_since.filter(|_| self.for_repair) {
            Some(since) => now.saturating_sub(since) >= SMITH_PATIENCE,
            None => now.saturating_sub(self.since) >= WALK_PATIENCE,
        };
        if away <= near || late {
            self.arrive(npc, away <= NPC_REACH, now);
            return None;
        }
        if let (Some(finder), false) = (&self.finder, self.way_asked) {
            let to = Waypoint { x, z, y: None };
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
        match self.nearest {
            Some((least, since)) if away > least - 1.0 => {
                if now.saturating_sub(since) >= NO_NEARER {
                    self.arrive(npc, away <= NPC_REACH, now);
                    return None;
                }
            }
            _ => self.nearest = Some((away, now)),
        }
        let shown = world
            .destination()
            .is_some_and(|d| (x - d.x).hypot(z - d.z) <= 1.0);
        let due = self
            .walked_at
            .is_none_or(|at| !shown && now.saturating_sub(at) >= WALK_RETRY);
        if !due {
            return None;
        }
        self.walked_at = Some(now);
        Some(Action::MoveTo(Position { x, y: me.y, z }))
    }

    fn trade(&mut self, world: &World, me: Position, now: Duration) -> Option<Action> {
        if let Some((wait, at)) = self.waiting {
            if now.saturating_sub(at) < ANSWER_WITHIN {
                return None;
            }
            // No answer: do not ask the same again in this visit.
            match wait {
                Wait::Sale(item) => {
                    self.unsold.insert(item);
                }
                Wait::Open(npc) => {
                    self.pass_over(npc);
                    // The store may open yet, and a character with an NPC
                    // open can use no item. The game takes the end after
                    // the open, so it closes that one too.
                    return self.ask(Wait::Close, Action::CloseNpc, now);
                }
                Wait::Buy(_) | Wait::Repair | Wait::Scroll | Wait::Close => {}
            }
            self.waiting = None;
        }
        let for_sale = world.inventory().find(|(slot, stack)| {
            self.sell.contains(&stack.item_id)
                && !self.unsold.contains(&stack.item_id)
                && !self.sold.contains(slot)
        });
        if let Some((slot, stack)) = for_sale {
            if let Err(meanwhile) = self.at_counter(world, me, now) {
                return meanwhile;
            }
            let sale = Action::Sell {
                slot,
                quantity: stack.quantity,
            };
            return self.ask(Wait::Sale(stack.item_id), sale, now);
        }
        if self.repair && !self.repaired {
            // No walk for gear that is whole.
            if world.most_worn().is_some_and(|(_, left)| left < 100) {
                if let Err(meanwhile) = self.at_smith(world, me, now) {
                    return meanwhile;
                }
            }
            self.repaired = true;
            return self.ask(Wait::Repair, Action::RepairAll, now);
        }
        let wanted = self
            .stock
            .iter()
            .copied()
            .find(|s| !self.bought.contains(&s.item) && Self::count(world, s.item) < s.up_to);
        if let Some(stock) = wanted {
            if let Err(meanwhile) = self.at_counter(world, me, now) {
                return meanwhile;
            }
            self.bought.insert(stock.item);
            let buy = Action::Buy {
                item: stock.item,
                quantity: stock.up_to - Self::count(world, stock.item),
            };
            return self.ask(Wait::Buy(stock.item), buy, now);
        }
        if self.counter == Counter::Open {
            self.counter = Counter::Without;
            return self.ask(Wait::Close, Action::CloseNpc, now);
        }
        // Done. Whether the visit helped shows once the bag is told again;
        // until then nothing new is started.
        self.visits += 1;
        self.just_visited = true;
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
            GameEvent::NpcOffers { npc, repairs } => {
                self.smiths.insert(*npc, *repairs);
            }
            // The game may number its NPCs anew.
            GameEvent::Connected => self.smiths.clear(),
            GameEvent::EnteredWorld { .. }
            | GameEvent::ItemUsed { .. }
            | GameEvent::ItemUseRefused { .. }
            | GameEvent::NpcOpened { .. }
            | GameEvent::NpcRefused { .. }
            | GameEvent::NpcClosed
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
                self.in_town = now;
                self.enter(Stage::Walking, now);
                None
            }
            Stage::Leaving => self.leave(world, now),
            Stage::Walking => self.walk(world, me, now),
            Stage::Trading => self.trade(world, me, now),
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

    const SMITH: EntityId = EntityId {
        space: crate::world::IdSpace::Object,
        raw: 70,
    };

    /// An NPC with no name comes into view.
    fn npc(raw: i64, x: f32) -> GameEvent {
        GameEvent::EntityAppeared {
            id: EntityId::object(raw),
            kind: EntityKind::Npc,
            position: at(x, 0.0),
        }
    }

    fn open(raw: i64) -> Option<Action> {
        Some(Action::OpenNpc {
            npc: EntityId::object(raw),
            service: NpcService::Store,
        })
    }

    fn opened(raw: i64) -> GameEvent {
        GameEvent::NpcOpened {
            npc: EntityId::object(raw),
            service: NpcService::Store,
            repairs: false,
        }
    }

    /// The store of an NPC that repairs as well.
    fn opened_smith(raw: i64) -> GameEvent {
        GameEvent::NpcOpened {
            npc: EntityId::object(raw),
            service: NpcService::Store,
            repairs: true,
        }
    }

    fn no_store(raw: i64) -> GameEvent {
        GameEvent::NpcRefused {
            npc: EntityId::object(raw),
            reason: "it does not offer that".to_owned(),
        }
    }

    /// A character that just arrived in town at 0, 0 by its scroll, at 30
    /// seconds, with one thing to sell and potions to buy.
    fn in_town(town: Town) -> (World, Town) {
        let (mut world, _) = start(&[(0, POTION, 4), (1, SCROLL, 2), (2, JUNK, 3)]);
        let mut town = town;
        tell(
            &mut world,
            &mut town,
            bag(&[(0, POTION, 4), (1, SCROLL, 2), (2, JUNK, 3)]),
        );
        tell(&mut world, &mut town, worn(20));
        town.decide(&world, secs(0.0));
        tell(&mut world, &mut town, GameEvent::ItemUsed { slot: Some(1) });
        tell(&mut world, &mut town, entered(0.0, 0.0));
        town.decide(&world, secs(30.0));
        (world, town)
    }

    fn shopper() -> Town {
        Town::new()
            .with_scrolls([SCROLL])
            .with_stock(Stock {
                item: POTION,
                at_least: 5,
                up_to: 50,
            })
            .selling([JUNK])
    }

    const SALE: Option<Action> = Some(Action::Sell {
        slot: 2,
        quantity: 3,
    });

    #[test]
    fn asks_the_next_npc_when_one_has_no_store() {
        let (mut world, mut town) = in_town(shopper());
        // Far first: the nearest is asked first all the same.
        tell(&mut world, &mut town, npc(72, 90.0));
        tell(&mut world, &mut town, npc(71, 20.0));
        town.decide(&world, secs(30.1));
        assert_eq!(town.decide(&world, secs(30.2)), open(71));
        assert_eq!(town.decide(&world, secs(30.3)), None);
        tell(&mut world, &mut town, no_store(71));
        assert_eq!(town.decide(&world, secs(30.4)), open(72));
        // An answer that does not come is a no as well.
        assert_eq!(town.decide(&world, secs(35.3)), None);
        assert_eq!(town.decide(&world, secs(35.5)), Some(Action::CloseNpc));
        tell(&mut world, &mut town, GameEvent::NpcClosed);
        // Nobody is left to ask, but another may come into view yet.
        assert_eq!(town.decide(&world, secs(35.6)), None);
        tell(&mut world, &mut town, npc(73, 50.0));
        assert_eq!(town.decide(&world, secs(36.0)), open(73));
        tell(&mut world, &mut town, opened(73));
        assert_eq!(town.decide(&world, secs(36.1)), SALE);
    }

    #[test]
    fn asks_the_named_npc_first_and_others_when_it_has_no_store() {
        let (mut world, mut town) = in_town(shopper().at_npc("Guard"));
        tell(&mut world, &mut town, npc(71, 4.0));
        tell(&mut world, &mut town, npc(72, 8.0));
        tell(
            &mut world,
            &mut town,
            GameEvent::EntityNamed {
                id: EntityId::object(72),
                name: "Guard".to_owned(),
            },
        );
        assert_eq!(town.decide(&world, secs(30.1)), None);
        assert_eq!(town.decide(&world, secs(30.2)), open(72));
        tell(&mut world, &mut town, no_store(72));
        assert_eq!(town.decide(&world, secs(30.3)), open(71));
        tell(&mut world, &mut town, opened(71));
        assert_eq!(town.decide(&world, secs(30.4)), SALE);
    }

    #[test]
    fn walks_into_reach_of_an_npc_that_was_not_named() {
        let (mut world, mut town) = in_town(shopper());
        tell(&mut world, &mut town, npc(71, 900.0));
        town.decide(&world, secs(30.1));
        assert_eq!(town.decide(&world, secs(30.2)), None);
        assert_eq!(town.stage(), Stage::Walking);
        assert_eq!(
            town.decide(&world, secs(30.3)),
            Some(Action::MoveTo(at(900.0, 0.0)))
        );
        tell(
            &mut world,
            &mut town,
            GameEvent::SelfMoved {
                position: at(720.0, 0.0),
            },
        );
        assert_eq!(town.decide(&world, secs(33.0)), None);
        assert_eq!(town.stage(), Stage::Trading);
        assert_eq!(town.decide(&world, secs(33.1)), open(71));
    }

    #[test]
    fn an_npc_it_does_not_reach_is_given_up() {
        let (mut world, mut town) = in_town(shopper());
        tell(&mut world, &mut town, npc(71, 900.0));
        town.decide(&world, secs(30.1));
        town.decide(&world, secs(30.2));
        assert_eq!(town.stage(), Stage::Walking);
        assert_eq!(town.decide(&world, secs(151.0)), None);
        assert_eq!(town.stage(), Stage::Trading);
        // It trades where it stands.
        assert_eq!(town.decide(&world, secs(151.1)), SALE);
    }

    #[test]
    fn a_wall_on_the_way_to_one_npc_sends_it_to_another() {
        let (mut world, mut town) = in_town(shopper());
        tell(&mut world, &mut town, npc(71, 500.0));
        tell(&mut world, &mut town, npc(72, -600.0));
        town.decide(&world, secs(30.1));
        town.decide(&world, secs(30.2));
        assert_eq!(
            town.decide(&world, secs(30.3)),
            Some(Action::MoveTo(at(500.0, 0.0)))
        );
        // It comes some way, and no farther.
        tell(
            &mut world,
            &mut town,
            GameEvent::SelfMoved {
                position: at(50.0, 0.0),
            },
        );
        town.decide(&world, secs(35.0));
        town.decide(&world, secs(54.0));
        assert_eq!(town.stage(), Stage::Walking);
        assert_eq!(town.decide(&world, secs(55.1)), None);
        assert_eq!(town.stage(), Stage::Trading);
        assert_eq!(town.decide(&world, secs(55.2)), None);
        assert_eq!(
            town.decide(&world, secs(55.3)),
            Some(Action::MoveTo(at(-600.0, 0.0)))
        );
    }

    #[test]
    fn asks_no_more_than_some_npcs() {
        let (mut world, mut town) = in_town(shopper());
        for raw in 71..90 {
            tell(&mut world, &mut town, npc(raw, raw as f32));
        }
        town.decide(&world, secs(30.1));
        for raw in 71..77 {
            assert_eq!(town.decide(&world, secs(30.2)), open(raw));
            tell(&mut world, &mut town, no_store(raw));
        }
        assert_eq!(town.decide(&world, secs(30.3)), SALE);
    }

    #[test]
    fn an_open_that_is_not_answered_is_ended() {
        let (mut world, mut town) = in_town(shopper());
        tell(&mut world, &mut town, npc(71, 20.0));
        town.decide(&world, secs(30.1));
        assert_eq!(town.decide(&world, secs(30.2)), open(71));
        assert_eq!(town.decide(&world, secs(35.1)), None);
        assert_eq!(town.decide(&world, secs(35.3)), Some(Action::CloseNpc));
        // The late answer opens nothing for it, and the NPC is not asked again.
        tell(&mut world, &mut town, opened(71));
        assert_eq!(town.decide(&world, secs(35.4)), None);
        tell(&mut world, &mut town, GameEvent::NpcClosed);
        tell(&mut world, &mut town, npc(72, 30.0));
        assert_eq!(town.decide(&world, secs(35.5)), open(72));
    }

    #[test]
    fn a_store_that_was_closed_on_it_is_opened_again() {
        let (mut world, mut town) = in_town(shopper());
        tell(&mut world, &mut town, npc(71, 20.0));
        town.decide(&world, secs(30.1));
        assert_eq!(town.decide(&world, secs(30.2)), open(71));
        tell(&mut world, &mut town, opened(71));
        assert_eq!(town.decide(&world, secs(30.3)), SALE);
        tell(&mut world, &mut town, GameEvent::NpcClosed);
        tell(
            &mut world,
            &mut town,
            GameEvent::Sold {
                slot: Some(2),
                gold: None,
            },
        );
        // For the potions.
        assert_eq!(town.decide(&world, secs(30.4)), open(71));
    }

    const BUY: Option<Action> = Some(Action::Buy {
        item: POTION,
        quantity: 46,
    });

    /// A worn item with `current` of 40 left.
    fn worn(current: i32) -> GameEvent {
        GameEvent::WornDurability(vec![crate::link::Durability {
            slot: 6,
            current,
            max: 40,
        }])
    }

    fn sold() -> GameEvent {
        GameEvent::Sold {
            slot: Some(2),
            gold: None,
        }
    }

    fn repaired() -> GameEvent {
        GameEvent::Repaired { gold_spent: 9 }
    }

    /// Lets a visit that has bought everything end, and leaves the
    /// character well stocked.
    fn finish(world: &mut World, town: &mut Town, at: f32) {
        let bought = GameEvent::Bought {
            item: POTION,
            quantity: 46,
        };
        tell(world, town, bought);
        assert_eq!(town.decide(world, secs(at)), Some(Action::CloseNpc));
        tell(world, town, GameEvent::NpcClosed);
        assert_eq!(town.decide(world, secs(at + 0.1)), None);
        assert_eq!(town.stage(), Stage::Idle);
        tell(world, town, bag(&[(0, POTION, 50), (1, SCROLL, 5)]));
        assert_eq!(town.decide(world, secs(at + 0.2)), None);
    }

    #[test]
    fn goes_on_to_an_npc_that_repairs_and_remembers_it() {
        let (mut world, mut town) = in_town(shopper().repairing());
        tell(&mut world, &mut town, npc(71, 20.0));
        tell(&mut world, &mut town, npc(72, 90.0));
        town.decide(&world, secs(30.1));
        assert_eq!(town.decide(&world, secs(30.2)), open(71));
        tell(&mut world, &mut town, opened(71));
        assert_eq!(town.decide(&world, secs(30.3)), SALE);
        tell(&mut world, &mut town, sold());
        // That one does not repair: it is left before the next is asked.
        assert_eq!(town.decide(&world, secs(30.4)), Some(Action::CloseNpc));
        tell(&mut world, &mut town, GameEvent::NpcClosed);
        assert_eq!(town.decide(&world, secs(30.5)), open(72));
        tell(&mut world, &mut town, opened_smith(72));
        assert_eq!(town.decide(&world, secs(30.6)), Some(Action::RepairAll));
        tell(&mut world, &mut town, repaired());
        // Its store is open: it buys there.
        assert_eq!(town.decide(&world, secs(30.7)), BUY);
        finish(&mut world, &mut town, 31.0);

        // Rested, and it has enough.
        assert_eq!(town.decide(&world, secs(150.0)), None);

        // The next visit goes to that one at once, though 71 is nearer.
        tell(
            &mut world,
            &mut town,
            bag(&[(0, POTION, 4), (1, SCROLL, 5)]),
        );
        assert_eq!(
            town.decide(&world, secs(200.0)),
            Some(Action::UseItem { slot: 1 })
        );
        tell(&mut world, &mut town, GameEvent::ItemUsed { slot: Some(1) });
        tell(&mut world, &mut town, entered(0.0, 0.0));
        tell(&mut world, &mut town, npc(71, 20.0));
        tell(&mut world, &mut town, npc(72, 90.0));
        town.decide(&world, secs(230.0));
        town.decide(&world, secs(230.1));
        assert_eq!(town.decide(&world, secs(230.2)), open(72));

        // Another connection: the ids may mean others.
        tell(&mut world, &mut town, GameEvent::Connected);
        assert!(town.smiths.is_empty());
    }

    #[test]
    fn goes_straight_to_the_npc_that_said_it_repairs() {
        let offers = |raw, repairs| GameEvent::NpcOffers {
            npc: EntityId::object(raw),
            repairs,
        };
        let (mut world, mut town) = in_town(shopper().repairing());
        for (raw, x, repairs) in [(71, 20.0, false), (73, 40.0, false), (72, 900.0, true)] {
            tell(&mut world, &mut town, npc(raw, x));
            tell(&mut world, &mut town, offers(raw, repairs));
        }
        town.decide(&world, secs(30.1));
        assert_eq!(town.decide(&world, secs(30.2)), open(71));
        tell(&mut world, &mut town, opened(71));
        assert_eq!(town.decide(&world, secs(30.3)), SALE);
        tell(&mut world, &mut town, sold());
        assert_eq!(town.decide(&world, secs(30.4)), Some(Action::CloseNpc));
        tell(&mut world, &mut town, GameEvent::NpcClosed);
        // Past 73, which does not.
        assert_eq!(town.decide(&world, secs(30.5)), None);
        assert_eq!(town.stage(), Stage::Walking);
        assert_eq!(town.target, Some(EntityId::object(72)));
        tell(&mut world, &mut town, entered(880.0, 0.0));
        for (raw, x, repairs) in [(73, 40.0, false), (72, 900.0, true)] {
            tell(&mut world, &mut town, npc(raw, x));
            tell(&mut world, &mut town, offers(raw, repairs));
        }
        assert_eq!(town.decide(&world, secs(40.0)), None);
        assert_eq!(town.decide(&world, secs(40.1)), open(72));
        tell(&mut world, &mut town, opened_smith(72));
        assert_eq!(town.decide(&world, secs(40.2)), Some(Action::RepairAll));
        tell(&mut world, &mut town, repaired());
        assert_eq!(town.decide(&world, secs(40.3)), BUY);
    }

    #[test]
    fn goes_where_the_game_files_put_one_that_repairs() {
        let frame = |x| GameEvent::EnteredWorld {
            zone: "town".to_owned(),
            frame: "97/168".to_owned(),
            position: at(x, 0.0),
        };
        // The next town's, the one here, and one a little farther.
        let places = [(6432.0, 9000.0), (6532.0, 1056.0), (6582.0, 1056.0)];
        let shopper = shopper().repairing().with_smiths_at(places);
        let (mut world, mut town) = in_town(shopper);
        tell(&mut world, &mut town, frame(0.0));
        let near = |raw, x, repairs| {
            let offers = GameEvent::NpcOffers {
                npc: EntityId::object(raw),
                repairs,
            };
            [npc(raw, x), offers]
        };
        for event in near(71, 20.0, false) {
            tell(&mut world, &mut town, event);
        }
        town.decide(&world, secs(30.1));
        assert_eq!(town.decide(&world, secs(30.2)), open(71));
        tell(&mut world, &mut town, opened(71));
        assert_eq!(town.decide(&world, secs(30.3)), SALE);
        tell(&mut world, &mut town, sold());
        assert_eq!(town.decide(&world, secs(30.4)), Some(Action::CloseNpc));
        tell(&mut world, &mut town, GameEvent::NpcClosed);
        assert_eq!(town.decide(&world, secs(30.5)), None);
        assert_eq!(town.heading, Some(1));
        assert_eq!(
            town.decide(&world, secs(30.6)),
            Some(Action::MoveTo(at(1000.0, 0.0)))
        );
        // There, and nobody is: on to the other place.
        tell(&mut world, &mut town, frame(990.0));
        assert_eq!(town.decide(&world, secs(40.0)), None);
        assert_eq!(town.been, [1]);
        assert_eq!(town.decide(&world, secs(40.1)), None);
        assert_eq!(town.heading, Some(2));
        // One comes into view on the way: to that one.
        for event in near(72, 1300.0, true) {
            tell(&mut world, &mut town, event);
        }
        assert_eq!(town.decide(&world, secs(40.2)), None);
        assert_eq!(town.decide(&world, secs(40.3)), None);
        assert_eq!(
            (town.heading, town.target),
            (None, Some(EntityId::object(72)))
        );
        assert_eq!(
            town.decide(&world, secs(40.4)),
            Some(Action::MoveTo(at(1300.0, 0.0)))
        );
    }

    #[test]
    fn makes_no_walk_to_a_smith_for_gear_that_is_whole() {
        // Whole, or its durability is not known.
        for gear in [worn(40), GameEvent::WornDurability(Vec::new())] {
            let (mut world, mut town) = in_town(shopper().repairing());
            tell(&mut world, &mut town, gear);
            tell(&mut world, &mut town, npc(71, 20.0));
            tell(&mut world, &mut town, npc(72, 900.0));
            let smith = GameEvent::NpcOffers {
                npc: EntityId::object(72),
                repairs: true,
            };
            tell(&mut world, &mut town, smith);
            town.decide(&world, secs(30.1));
            assert_eq!(town.decide(&world, secs(30.2)), open(71));
            tell(&mut world, &mut town, opened(71));
            assert_eq!(town.decide(&world, secs(30.3)), SALE);
            tell(&mut world, &mut town, sold());
            // What it carries may be worn: a server up to 0.1.860 repairs that.
            assert_eq!(town.decide(&world, secs(30.4)), Some(Action::RepairAll));
            tell(
                &mut world,
                &mut town,
                GameEvent::RepairRefused {
                    reason: RepairRefusal::NoSmith,
                },
            );
            assert_eq!(town.decide(&world, secs(30.5)), BUY);
        }
    }

    #[test]
    fn asks_for_the_repair_where_it_stands_when_no_npc_repairs() {
        let (mut world, mut town) = in_town(shopper().repairing());
        tell(&mut world, &mut town, npc(71, 20.0));
        town.decide(&world, secs(30.1));
        assert_eq!(town.decide(&world, secs(30.2)), open(71));
        tell(&mut world, &mut town, opened(71));
        assert_eq!(town.decide(&world, secs(30.3)), SALE);
        tell(&mut world, &mut town, sold());
        // A smith may come into view yet.
        assert_eq!(town.decide(&world, secs(30.4)), None);
        assert_eq!(town.decide(&world, secs(44.9)), None);
        assert_eq!(town.decide(&world, secs(45.1)), Some(Action::RepairAll));
        // An OpenSRO server after 0.1.860 says no; the visit goes on.
        tell(
            &mut world,
            &mut town,
            GameEvent::RepairRefused {
                reason: RepairRefusal::NoSmith,
            },
        );
        assert_eq!(town.decide(&world, secs(45.2)), BUY);
        finish(&mut world, &mut town, 46.0);
    }

    #[test]
    fn buys_all_the_same_when_the_smith_cannot_be_reached() {
        let (mut world, mut town) = in_town(shopper().repairing());
        tell(&mut world, &mut town, npc(71, 20.0));
        tell(&mut world, &mut town, npc(72, 900.0));
        town.decide(&world, secs(30.1));
        assert_eq!(town.decide(&world, secs(30.2)), open(71));
        tell(&mut world, &mut town, opened(71));
        assert_eq!(town.decide(&world, secs(30.3)), SALE);
        tell(&mut world, &mut town, sold());
        assert_eq!(town.decide(&world, secs(30.4)), Some(Action::CloseNpc));
        tell(&mut world, &mut town, GameEvent::NpcClosed);
        // It walks, and comes no nearer: a wall.
        assert_eq!(town.decide(&world, secs(30.5)), None);
        assert_eq!(town.stage(), Stage::Walking);
        assert!(matches!(
            town.decide(&world, secs(30.6)),
            Some(Action::MoveTo(_))
        ));
        town.decide(&world, secs(51.0));
        assert_eq!(town.stage(), Stage::Trading);
        // Nobody else is there: it asks where it stands, and then goes back
        // to the store for the potions.
        assert_eq!(town.decide(&world, secs(51.1)), Some(Action::RepairAll));
        tell(&mut world, &mut town, repaired());
        assert_eq!(town.decide(&world, secs(51.2)), open(71));
        tell(&mut world, &mut town, opened(71));
        assert_eq!(town.decide(&world, secs(51.3)), BUY);
        finish(&mut world, &mut town, 52.0);
    }

    #[test]
    fn asks_only_so_many_npcs_for_the_repair() {
        let (mut world, mut town) = in_town(shopper().repairing());
        for raw in 0..20_i16 {
            tell(
                &mut world,
                &mut town,
                npc(100 + i64::from(raw), 5.0 + f32::from(raw)),
            );
        }
        town.decide(&world, secs(30.05));
        assert_eq!(town.decide(&world, secs(30.06)), open(100));
        tell(&mut world, &mut town, opened(100));
        assert_eq!(town.decide(&world, secs(30.07)), SALE);
        tell(&mut world, &mut town, sold());
        assert_eq!(town.decide(&world, secs(30.08)), Some(Action::CloseNpc));
        tell(&mut world, &mut town, GameEvent::NpcClosed);
        for raw in 0..SMITH_TRIES {
            let raw = 101 + i64::try_from(raw).unwrap();
            assert_eq!(town.decide(&world, secs(30.1)), open(raw));
            tell(&mut world, &mut town, no_store(raw));
        }
        assert_eq!(town.decide(&world, secs(30.2)), Some(Action::RepairAll));
        tell(&mut world, &mut town, repaired());
        // Those were not asked for a store to trade at: there is one still.
        assert_eq!(town.decide(&world, secs(30.3)), open(100));
        tell(&mut world, &mut town, opened(100));
        assert_eq!(town.decide(&world, secs(30.4)), BUY);
    }

    #[test]
    fn a_repair_it_cannot_pay_does_not_end_the_visit() {
        let (mut world, mut town) = in_town(shopper().repairing());
        tell(&mut world, &mut town, npc(72, 20.0));
        town.decide(&world, secs(30.1));
        assert_eq!(town.decide(&world, secs(30.2)), open(72));
        tell(&mut world, &mut town, opened_smith(72));
        assert_eq!(town.decide(&world, secs(30.3)), SALE);
        tell(&mut world, &mut town, sold());
        assert_eq!(town.decide(&world, secs(30.4)), Some(Action::RepairAll));
        tell(
            &mut world,
            &mut town,
            GameEvent::RepairRefused {
                reason: RepairRefusal::NotEnoughGold,
            },
        );
        assert_eq!(town.decide(&world, secs(30.5)), BUY);
    }

    #[test]
    fn a_broken_item_starts_a_visit_when_it_repairs() {
        let (mut world, mut town) = start(&[(0, POTION, 5), (1, SCROLL, 3)]);
        tell(&mut world, &mut town, worn(1));
        assert_eq!(town.decide(&world, secs(0.0)), None);
        tell(&mut world, &mut town, worn(0));
        let scroll = Some(Action::UseItem { slot: 1 });
        assert_eq!(town.decide(&world, secs(1.0)), scroll);
        tell(&mut world, &mut town, GameEvent::ItemUsed { slot: Some(1) });
        tell(&mut world, &mut town, entered(0.0, 0.0));
        tell(&mut world, &mut town, npc(72, 20.0));
        town.decide(&world, secs(30.0));
        town.decide(&world, secs(30.1));
        assert_eq!(town.decide(&world, secs(30.2)), open(72));
        tell(&mut world, &mut town, opened_smith(72));
        assert_eq!(town.decide(&world, secs(30.3)), Some(Action::RepairAll));
        tell(
            &mut world,
            &mut town,
            GameEvent::RepairRefused {
                reason: RepairRefusal::NotEnoughGold,
            },
        );
        // It has potions left, but buys up to its stock in passing.
        assert!(matches!(
            town.decide(&world, secs(30.4)),
            Some(Action::Buy { .. })
        ));
        tell(
            &mut world,
            &mut town,
            GameEvent::BuyRefused {
                item: None,
                reason: "no gold".to_owned(),
            },
        );
        assert_eq!(town.decide(&world, secs(30.5)), Some(Action::CloseNpc));
        tell(&mut world, &mut town, GameEvent::NpcClosed);
        assert_eq!(town.decide(&world, secs(30.6)), None);
        // Still broken: it does not run to town again and again.
        assert_eq!(town.decide(&world, secs(100.0)), None);
        assert_eq!(town.decide(&world, secs(600.0)), None);
        assert_eq!(town.decide(&world, secs(800.0)), scroll);

        // Without the wish to repair it is no reason to go.
        let (mut world, _) = start(&[(0, POTION, 5), (1, SCROLL, 1)]);
        let mut town = shopper();
        tell(
            &mut world,
            &mut town,
            bag(&[(0, POTION, 5), (1, SCROLL, 1)]),
        );
        tell(&mut world, &mut town, worn(0));
        assert_eq!(town.decide(&world, secs(0.0)), None);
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

        // In town. No NPC was named: trade at one that is near.
        tell(&mut world, &mut town, entered(0.0, 0.0));
        assert_eq!(town.decide(&world, secs(30.0)), None);
        assert_eq!(town.decide(&world, secs(30.1)), None);
        assert_eq!(town.stage(), Stage::Trading);
        // None is in view yet.
        assert_eq!(town.decide(&world, secs(30.11)), None);
        tell(&mut world, &mut town, npc(SMITH.raw, 30.0));
        assert_eq!(town.decide(&world, secs(30.12)), open(SMITH.raw));
        tell(&mut world, &mut town, opened_smith(SMITH.raw));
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
        // The store is closed, and once that is answered the visit is over.
        assert_eq!(town.decide(&world, secs(30.55)), Some(Action::CloseNpc));
        assert_eq!(town.decide(&world, secs(30.57)), None);
        assert_eq!(town.stage(), Stage::Trading);
        tell(&mut world, &mut town, GameEvent::NpcClosed);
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
        // No NPC comes into view: after a while it buys where it stands.
        assert_eq!(town.decide(&world, secs(44.9)), None);
        assert_eq!(
            town.decide(&world, secs(45.0)),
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
        assert_eq!(town.decide(&world, secs(45.1)), None);
        assert_eq!(town.visits(), 1);
        // Rested, and still short: no scroll is spent on it.
        assert_eq!(town.decide(&world, secs(110.0)), None);
        assert_eq!(town.stage(), Stage::Idle);
        assert_eq!(town.decide(&world, secs(600.0)), None);
        // Much later it tries again.
        assert_eq!(
            town.decide(&world, secs(711.0)),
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
