//! Pets: call them out, have the fighting pet attack what the character
//! attacks, and have the picking pet fetch what lies on the ground.
//!
//! The rules it follows are read in OpenSRO's server code
//! (`server/internal/session/cossummon.go`, `coscommand.go`, `cosai.go`):
//!
//! - A pet comes out when its item is used, and goes back in when the item
//!   is used again. So an item is used only when the bot knows its pet is
//!   not out.
//! - The server tells an owner of the pets that are out when the character
//!   enters the world. For a pet with things in its bag, the link cannot
//!   read which item it belongs to; while such a pet is out the bot calls
//!   no pet, since it could not tell a call from a recall.
//! - A fighting pet attacks the monster its owner names, until that dies or
//!   the pet is told to follow.
//! - A picking pet fetches the item its owner names. The server's notes
//!   say the game's own client names the nearest item within 500 units;
//!   this behaviour does the same, measured from the character.
//!
//! How long it waits after an arrival before calling ([`SETTLE`]), before
//! using the same item again ([`CALL_AGAIN`]) and for a fetch to end
//! ([`FETCH_PATIENCE`]) are its own choices.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use crate::behaviour::{Behaviour, Lane};
use crate::link::{Action, GameEvent, PetItemState};
use crate::world::{EntityId, EntityKind, IdSpace, PetKind, World};

/// The wait after an arrival before a pet is called, so that the server's
/// word on the pets already out has come.
pub const SETTLE: Duration = Duration::from_secs(5);
/// The wait before the same item is used again.
pub const CALL_AGAIN: Duration = Duration::from_secs(60);
/// How long a fetch is waited for before another item is named.
pub const FETCH_PATIENCE: Duration = Duration::from_secs(15);
/// How far from the character an item is named to the picking pet.
pub const FETCH_REACH: f32 = 500.0;

/// The pets behaviour. See the module's text.
#[derive(Debug, Default)]
pub struct Pets {
    call: BTreeSet<i64>,
    attack: bool,
    fetch: bool,
    fetch_radius: Option<f32>,
    orders: Option<crate::Orders>,
    gold_only: bool,
    skip: BTreeSet<i64>,
    arrived_at: Option<Duration>,
    arrived: bool,
    used: BTreeMap<u8, Duration>,
    /// The monster the character last hit, and whether the pet was told.
    struck: Option<(EntityId, bool)>,
    fetching: Option<(EntityId, Duration)>,
    refused: BTreeSet<EntityId>,
    /// How many times a pet was called out.
    pub called: u32,
    /// How many of the items the picking pet was sent for left the ground.
    pub fetched: u32,
}

impl Pets {
    /// Respect the active named area's pickup circle for new fetches.
    pub fn following(mut self, orders: crate::Orders) -> Self {
        self.orders = Some(orders);
        self
    }

    /// A behaviour that does nothing yet.
    pub fn new() -> Self {
        Pets::default()
    }

    /// The items whose pets are called out, by item id.
    pub fn calling(mut self, items: impl IntoIterator<Item = i64>) -> Self {
        self.call = items.into_iter().collect();
        self
    }

    /// The fighting pet attacks what the character attacks.
    pub fn attacking(mut self) -> Self {
        self.attack = true;
        self
    }

    /// The picking pet fetches what lies on the ground: gold only, or
    /// everything but the items of the ids in `skip`.
    pub fn fetching(mut self, gold_only: bool, skip: impl IntoIterator<Item = i64>) -> Self {
        self.fetch = true;
        self.gold_only = gold_only;
        self.skip = skip.into_iter().collect();
        self
    }

    /// Limit new fetch orders to this ground distance from the character
    /// in world units. This cannot extend the pet's normal reach.
    pub fn fetch_within(mut self, radius: f32) -> Self {
        self.fetch_radius = Some(radius);
        self
    }

    fn call_out(&mut self, world: &World, now: Duration) -> Option<Action> {
        if self.call.is_empty() {
            return None;
        }
        let arrived_at = *self.arrived_at.get_or_insert(now);
        if now.saturating_sub(arrived_at) < SETTLE {
            return None;
        }
        // A pet out whose item is not known: any use could be a recall.
        if world.pets().any(|pet| {
            matches!(
                pet.kind,
                PetKind::Fighter | PetKind::Picker | PetKind::Unknown
            ) && pet.item_slot.is_none()
        }) {
            return None;
        }
        let slot = world
            .inventory()
            .filter(|(_, stack)| self.call.contains(&stack.item_id))
            .map(|(slot, _)| slot)
            .filter(|slot| world.pets().all(|pet| pet.item_slot != Some(*slot)))
            // A pet that is dead, or whose time ran out, does not come.
            .filter(|slot| world.pet_item(*slot) != Some(PetItemState::Dead))
            .filter(|slot| world.pet_item(*slot) != Some(PetItemState::Out))
            .find(|slot| {
                self.used
                    .get(slot)
                    .is_none_or(|at| now.saturating_sub(*at) >= CALL_AGAIN)
            })?;
        self.used.insert(slot, now);
        self.called += 1;
        Some(Action::UseItem { slot })
    }

    fn set_on(&mut self, world: &World) -> Option<Action> {
        if !self.attack {
            return None;
        }
        let (target, told) = self.struck?;
        if told {
            return None;
        }
        let pet = world.pets().find(|pet| pet.kind == PetKind::Fighter)?;
        // A monster that is gone or dead needs no pet.
        if !world.entity(target).is_some_and(|e| e.alive) {
            self.struck = None;
            return None;
        }
        self.struck = Some((target, true));
        Some(Action::PetAttack {
            pet: pet.id,
            target,
        })
    }

    fn fetch(&mut self, world: &World, now: Duration) -> Option<Action> {
        if !self.fetch {
            return None;
        }
        let pet = world.pets().find(|pet| pet.kind == PetKind::Picker)?;
        if let Some((item, since)) = self.fetching {
            if world.entity(item).is_some() && now.saturating_sub(since) < FETCH_PATIENCE {
                return None;
            }
            if world.entity(item).is_some() {
                // It was not fetched in time: leave it to the character.
                self.refused.insert(item);
            }
            self.fetching = None;
        }
        self.refused.retain(|item| world.entity(*item).is_some());
        let me = world.me().map(|id| id.raw);
        let here = world.position()?;
        let area = crate::loot::PickArea::active(world, self.orders.as_ref());
        let item = world
            .entities()
            .filter(|e| e.kind == EntityKind::GroundItem && !self.refused.contains(&e.id))
            .filter(|e| {
                e.item.is_some_and(|item| {
                    (item.owner.is_none() || item.owner == me)
                        && (item.gold || (!self.gold_only && !self.skip.contains(&item.item_id)))
                })
            })
            .filter(|e| area.permits(here, e.position, self.fetch_radius))
            .map(|e| (here.distance(e.position), e.id))
            .filter(|(distance, _)| *distance <= FETCH_REACH)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, id)| id)?;
        self.fetching = Some((item, now));
        Some(Action::PetPick { pet: pet.id, item })
    }
}

impl Behaviour for Pets {
    fn name(&self) -> &str {
        "pets"
    }

    fn lane(&self) -> Lane {
        Lane::Instant
    }

    fn priority(&self) -> i32 {
        40
    }

    fn on_event(&mut self, _world: &World, event: &GameEvent) {
        match event {
            GameEvent::EnteredWorld { .. } => {
                self.arrived = true;
                self.struck = None;
                self.fetching = None;
            }
            GameEvent::Disconnected => {
                self.arrived = false;
                self.arrived_at = None;
                self.used.clear();
                self.struck = None;
                self.fetching = None;
                self.refused.clear();
            }
            GameEvent::AttackLanded { target, .. } if target.space == IdSpace::Monster => {
                if self.struck.map(|(struck, _)| struck) != Some(*target) {
                    self.struck = Some((*target, false));
                }
            }
            GameEvent::EntityDied { id } | GameEvent::EntityGone { id } => {
                if self.struck.map(|(struck, _)| struck) == Some(*id) {
                    self.struck = None;
                }
                // The item the pet was sent for left the ground. The
                // server's own word on a fetch comes for some items and not
                // for others, so this is what counts one.
                if self.fetching.map(|(fetching, _)| fetching) == Some(*id) {
                    self.fetching = None;
                    self.fetched += 1;
                }
            }
            GameEvent::PetPicked { item, .. } => {
                if self.fetching.map(|(fetching, _)| fetching) == Some(*item) {
                    self.fetching = None;
                    self.fetched += 1;
                }
            }
            GameEvent::PetRefused {
                item: Some(item), ..
            } => {
                self.refused.insert(*item);
                if self.fetching.map(|(fetching, _)| fetching) == Some(*item) {
                    self.fetching = None;
                }
            }
            _ => {}
        }
    }

    fn decide(&mut self, world: &World, now: Duration) -> Option<Action> {
        if !world.in_world() || world.health().is_some_and(|h| h.current == 0) {
            return None;
        }
        if self.arrived {
            // The settling starts over at each arrival.
            self.arrived = false;
            self.arrived_at = Some(now);
        }
        self.call_out(world, now)
            .or_else(|| self.set_on(world))
            .or_else(|| self.fetch(world, now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::{Gauge, GroundItem, ItemStack, Pet, Position};

    const ME: EntityId = EntityId::object(1);
    const WOLF: EntityId = EntityId::object(70);
    const RABBIT: EntityId = EntityId::object(71);
    const WOLF_ITEM: i64 = 500;
    const RABBIT_ITEM: i64 = 501;

    fn at(x: f32) -> Position {
        Position { x, y: 0.0, z: 0.0 }
    }

    fn world() -> World {
        let mut world = World::new();
        for event in [
            GameEvent::Connected,
            GameEvent::EnteredWorld {
                zone: "field".to_owned(),
                frame: "1/1".to_owned(),
                position: at(0.0),
            },
            GameEvent::SelfId(ME),
            GameEvent::Health(Gauge {
                current: 100,
                max: 100,
            }),
            GameEvent::Inventory(vec![
                (
                    3,
                    ItemStack {
                        item_id: WOLF_ITEM,
                        quantity: 1,
                    },
                ),
                (
                    4,
                    ItemStack {
                        item_id: RABBIT_ITEM,
                        quantity: 1,
                    },
                ),
            ]),
        ] {
            world.apply(&event);
        }
        world
    }

    fn pet(id: EntityId, kind: PetKind, item_slot: Option<u8>) -> GameEvent {
        GameEvent::PetOut(Pet {
            id,
            kind,
            name: None,
            health: 100,
            max_health: None,
            hunger: None,
            level: None,
            item_slot,
        })
    }

    fn told(pets: &mut Pets, world: &mut World, event: GameEvent) {
        world.apply(&event);
        pets.on_event(world, &event);
    }

    fn drop_at(world: &mut World, raw: i64, x: f32, item: GroundItem) -> EntityId {
        let id = EntityId::ground_item(raw);
        world.apply(&GameEvent::EntityAppeared {
            id,
            kind: EntityKind::GroundItem,
            position: at(x),
        });
        world.apply(&GameEvent::EntityItem { id, item });
        id
    }

    fn gold(quantity: u32) -> GroundItem {
        GroundItem {
            item_id: 0,
            quantity,
            gold: true,
            owner: None,
        }
    }

    #[test]
    fn calls_each_pet_once_it_knows_which_are_out() {
        let secs = Duration::from_secs;
        let mut w = world();
        let mut pets = Pets::new().calling([WOLF_ITEM, RABBIT_ITEM]);
        // Not before the server had time to tell of the pets already out.
        assert_eq!(pets.decide(&w, secs(0)), None);
        assert_eq!(pets.decide(&w, secs(4)), None);
        assert_eq!(pets.decide(&w, secs(5)), Some(Action::UseItem { slot: 3 }));
        // The wolf came out of slot 3; the rabbit is called next, and the
        // wolf's item is not used again, which would put it away.
        told(&mut pets, &mut w, pet(WOLF, PetKind::Fighter, Some(3)));
        assert_eq!(pets.decide(&w, secs(6)), Some(Action::UseItem { slot: 4 }));
        told(&mut pets, &mut w, pet(RABBIT, PetKind::Picker, Some(4)));
        assert_eq!(pets.decide(&w, secs(7)), None);
        assert_eq!(pets.decide(&w, secs(500)), None);
        assert_eq!(pets.called, 2);
        // The wolf died: its item says so, and it is not called.
        told(&mut pets, &mut w, GameEvent::PetGone { id: WOLF });
        told(
            &mut pets,
            &mut w,
            GameEvent::PetItem {
                slot: 3,
                state: PetItemState::Dead,
            },
        );
        assert_eq!(pets.decide(&w, secs(600)), None);
        // Revived and put away, it is called again.
        told(
            &mut pets,
            &mut w,
            GameEvent::PetItem {
                slot: 3,
                state: PetItemState::Stored,
            },
        );
        assert_eq!(
            pets.decide(&w, secs(601)),
            Some(Action::UseItem { slot: 3 })
        );
    }

    #[test]
    fn calls_nothing_while_a_pet_of_an_unknown_item_is_out() {
        let secs = Duration::from_secs;
        let mut w = world();
        let mut pets = Pets::new().calling([WOLF_ITEM]);
        told(&mut pets, &mut w, pet(RABBIT, PetKind::Picker, None));
        assert_eq!(pets.decide(&w, secs(0)), None);
        assert_eq!(pets.decide(&w, secs(60)), None);
        // A ride is called by a scroll, not by a pet's item.
        let mut w = world();
        let mut pets = Pets::new().calling([WOLF_ITEM]);
        told(&mut pets, &mut w, pet(RABBIT, PetKind::Ride, None));
        pets.decide(&w, secs(0));
        assert_eq!(pets.decide(&w, secs(5)), Some(Action::UseItem { slot: 3 }));
        // An item that says its pet is out is left alone, and a use that
        // brought nothing is tried again only after a while.
        let mut w = world();
        let mut pets = Pets::new().calling([WOLF_ITEM]);
        pets.decide(&w, secs(0));
        assert_eq!(pets.decide(&w, secs(5)), Some(Action::UseItem { slot: 3 }));
        assert_eq!(pets.decide(&w, secs(30)), None);
        assert_eq!(
            pets.decide(&w, secs(5) + CALL_AGAIN),
            Some(Action::UseItem { slot: 3 })
        );
        told(
            &mut pets,
            &mut w,
            GameEvent::PetItem {
                slot: 3,
                state: PetItemState::Out,
            },
        );
        assert_eq!(pets.decide(&w, secs(900)), None);
    }

    #[test]
    fn sets_the_fighting_pet_on_what_the_character_hits() {
        let secs = Duration::from_secs;
        let mut w = world();
        let mut pets = Pets::new().attacking();
        let ghost = EntityId::monster(9);
        w.apply(&GameEvent::EntityAppeared {
            id: ghost,
            kind: EntityKind::Monster,
            position: at(10.0),
        });
        let blow = GameEvent::AttackLanded {
            target: ghost,
            damage: 5,
            critical: false,
        };
        // Without a pet nothing is ordered, and the blow is remembered.
        told(&mut pets, &mut w, blow.clone());
        assert_eq!(pets.decide(&w, secs(0)), None);
        told(&mut pets, &mut w, pet(WOLF, PetKind::Fighter, Some(3)));
        assert_eq!(
            pets.decide(&w, secs(1)),
            Some(Action::PetAttack {
                pet: WOLF,
                target: ghost
            })
        );
        // Once a monster.
        told(&mut pets, &mut w, blow.clone());
        assert_eq!(pets.decide(&w, secs(2)), None);
        // It died; the next one is ordered anew.
        told(&mut pets, &mut w, GameEvent::EntityDied { id: ghost });
        let next = EntityId::monster(10);
        w.apply(&GameEvent::EntityAppeared {
            id: next,
            kind: EntityKind::Monster,
            position: at(10.0),
        });
        told(
            &mut pets,
            &mut w,
            GameEvent::AttackLanded {
                target: next,
                damage: 5,
                critical: false,
            },
        );
        assert_eq!(
            pets.decide(&w, secs(3)),
            Some(Action::PetAttack {
                pet: WOLF,
                target: next
            })
        );
    }

    #[test]
    fn fetches_only_inside_the_active_named_area_pick_circle() {
        let mut w = world();
        let orders = crate::Orders::new();
        let (x, y) = crate::place::to_game(w.frame(), 0.0, 0.0).unwrap();
        orders.go_to_area(crate::Goal::Place { x, y }, 25.0, Some(2.5), None);
        crate::Travel::new(orders.clone()).decide(&w, Duration::ZERO);
        w.apply(&pet(RABBIT, PetKind::Picker, Some(4)));
        w.apply(&GameEvent::SelfMoved { position: at(27.0) });
        drop_at(&mut w, 1, 26.0, gold(5));
        let mut pets = Pets::new().fetching(false, []).following(orders);
        assert_eq!(pets.decide(&w, Duration::from_secs(1)), None);
        let item = drop_at(&mut w, 2, 25.0, gold(5));
        assert_eq!(
            pets.decide(&w, Duration::from_secs(2)),
            Some(Action::PetPick { pet: RABBIT, item })
        );
    }

    #[test]
    fn a_pick_radius_can_shorten_but_never_extend_pet_reach() {
        let mut w = world();
        w.apply(&pet(RABBIT, PetKind::Picker, Some(4)));
        let item = drop_at(&mut w, 1, 50.0, gold(5));
        let pick = |radius| {
            Pets::new()
                .fetching(false, [])
                .fetch_within(radius)
                .decide(&w, Duration::ZERO)
        };
        assert_eq!(pick(49.0), None);
        assert_eq!(pick(50.0), Some(Action::PetPick { pet: RABBIT, item }));

        w.apply(&GameEvent::EntityGone { id: item });
        drop_at(&mut w, 2, FETCH_REACH + 1.0, gold(5));
        let mut pets = Pets::new().fetching(false, []).fetch_within(1000.0);
        assert_eq!(pets.decide(&w, Duration::ZERO), None);
    }

    #[test]
    fn has_the_picking_pet_fetch_the_nearest_thing_it_may() {
        let secs = Duration::from_secs;
        let mut w = world();
        let mut pets = Pets::new().fetching(false, [77]);
        let far = drop_at(&mut w, 1, 400.0, gold(10));
        let near = drop_at(&mut w, 2, 50.0, gold(5));
        // Too far, another's, and an item to skip.
        drop_at(&mut w, 3, 600.0, gold(1));
        drop_at(
            &mut w,
            4,
            10.0,
            GroundItem {
                owner: Some(99),
                ..gold(1)
            },
        );
        drop_at(
            &mut w,
            5,
            5.0,
            GroundItem {
                item_id: 77,
                quantity: 1,
                gold: false,
                owner: None,
            },
        );
        assert_eq!(pets.decide(&w, secs(0)), None);
        told(&mut pets, &mut w, pet(RABBIT, PetKind::Picker, Some(4)));
        assert_eq!(
            pets.decide(&w, secs(1)),
            Some(Action::PetPick {
                pet: RABBIT,
                item: near
            })
        );
        // One fetch at a time.
        assert_eq!(pets.decide(&w, secs(2)), None);
        told(
            &mut pets,
            &mut w,
            GameEvent::PetPicked {
                pet: RABBIT,
                item: near,
            },
        );
        told(&mut pets, &mut w, GameEvent::EntityGone { id: near });
        assert_eq!(
            pets.decide(&w, secs(3)),
            Some(Action::PetPick {
                pet: RABBIT,
                item: far
            })
        );
        // Refused: that item is left alone, and nothing else is in reach.
        told(
            &mut pets,
            &mut w,
            GameEvent::PetRefused {
                pet: Some(RABBIT),
                item: Some(far),
                reason: "the pet is busy fetching".to_owned(),
            },
        );
        assert_eq!(pets.decide(&w, secs(4)), None);
        assert_eq!(pets.fetched, 1);
        // An item that is not fetched in time is given up too.
        let slow = drop_at(&mut w, 6, 20.0, gold(2));
        assert_eq!(
            pets.decide(&w, secs(5)),
            Some(Action::PetPick {
                pet: RABBIT,
                item: slow
            })
        );
        assert_eq!(pets.decide(&w, secs(5) + FETCH_PATIENCE), None);
    }
}
