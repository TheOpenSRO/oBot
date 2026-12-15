//! Protection: potions and pills for the character and for its pets.
//!
//! The behaviour does not know which items are which: that is in the
//! game's item table, which the engine does not read. Its caller gives it
//! the ids of the items of each [`Kind`].
//!
//! What each kind does, as OpenSRO's server code has it:
//!
//! - A health potion, a mana potion and a vigor potion (both gauges)
//!   restore the character (`server/internal/session/useitem.go`). Each
//!   kind has its own reuse lock there, so one does not hold back another.
//! - A Universal pill treats the six elemental states (freeze, frostbite,
//!   shock, burn, poison, zombie: bits 0 to 5 of the abnormal-state mask);
//!   a Purification pill ends one held state among mask 0x17fafc0
//!   (`session/curepill.go`, `docs/protocol/cure_pills.md`).
//! - A pet's health potion and its hunger potion are used on the pet, a
//!   pet revival potion on the bag slot of a dead pet's item
//!   (`session/cosuse.go`). The server refuses a health potion for a
//!   picking pet and a guild's soldier, and a hunger potion for any pet
//!   but one that grows.
//!
//! A dead character uses nothing: the one item the server lets the dead
//! use is a resurrection scroll.
//!
//! It uses the instant lane, so a potion goes out in the same step as a
//! blow or a walk. After asking for an item of a kind it waits [`RETRY`]
//! before asking for that kind again, whatever the answer was: the server
//! refuses an item used too soon and keeps it, so asking early costs
//! nothing but a refusal. A Purification pill waits
//! [`PURIFICATION_RETRY`], the reuse time of its rows in OpenSRO's notes
//! (`docs/protocol/cure_pills.md`), and the same dead pet's item is not
//! revived again within [`REVIVAL_RETRY`]. The other waits are this
//! behaviour's own choice.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use crate::behaviour::{Behaviour, Lane};
use crate::link::{Action, PetItemState};
use crate::world::{Gauge, PetKind, World};

/// How long to wait after asking for an item of a kind before asking for
/// another of that kind.
pub const RETRY: Duration = Duration::from_millis(1500);
/// How long to wait after a Purification pill.
pub const PURIFICATION_RETRY: Duration = Duration::from_secs(20);
/// How long to wait before reviving the same pet's item again.
pub const REVIVAL_RETRY: Duration = Duration::from_secs(10);

/// The abnormal states a Universal pill treats: the six elemental ones
/// (`server/internal/statuseffect/cure.go`).
pub const ELEMENTAL_STATES: u32 = 0x3f;
/// The abnormal states a Purification pill can end
/// (`docs/protocol/cure_pills.md`). Stun is not among them.
pub const PURIFIABLE_STATES: u32 = 0x017f_afc0;

/// A kind of item this behaviour uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// Restores the character's health.
    Health,
    /// Restores the character's mana.
    Mana,
    /// Restores both.
    Vigor,
    /// Treats the elemental states.
    Universal,
    /// Ends one other abnormal state.
    Purification,
    /// Restores a pet's health.
    PetHealth,
    /// Feeds a pet that grows.
    PetHunger,
    /// Brings a dead pet back.
    PetRevival,
}

/// When to use what. A percentage of 0 and `false` turn a use off.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Marks {
    /// A health potion under this percentage of health; a vigor potion
    /// when the bag holds no health potion.
    pub health_below: u32,
    /// A mana potion under this percentage of mana; a vigor potion when
    /// the bag holds no mana potion.
    pub mana_below: u32,
    /// A vigor potion under this percentage of health.
    pub vigor_health_below: u32,
    /// A vigor potion under this percentage of mana.
    pub vigor_mana_below: u32,
    /// A Universal pill while an elemental state is held.
    pub universal: bool,
    /// A Purification pill while a state it ends is held.
    pub purification: bool,
    /// A pet's health potion under this percentage of the pet's health.
    pub pet_health_below: u32,
    /// A hunger potion when a growing pet's hunger gauge is under this
    /// percentage.
    pub pet_hunger_below: u32,
    /// Bring a dead pet back.
    pub pet_revival: bool,
}

/// The protection behaviour. See the module text.
#[derive(Debug, Default)]
pub struct Protect {
    marks: Marks,
    items: BTreeMap<Kind, BTreeSet<i64>>,
    asked: BTreeMap<Kind, Duration>,
    revived: BTreeMap<u8, Duration>,
}

impl Protect {
    /// Drinks for health below `hp_below` percent and for mana below
    /// `mp_below` percent. 0 turns a side off. It knows no potions until it
    /// is given some.
    pub fn new(hp_below: u32, mp_below: u32) -> Self {
        Protect::with_marks(Marks {
            health_below: hp_below,
            mana_below: mp_below,
            ..Marks::default()
        })
    }

    /// Uses items at these marks. It knows no items until it is given
    /// some.
    pub fn with_marks(marks: Marks) -> Self {
        Protect {
            marks,
            ..Protect::default()
        }
    }

    /// The ids, in the game's item table, of the items of a kind.
    pub fn with_items(mut self, kind: Kind, ids: impl IntoIterator<Item = i64>) -> Self {
        self.items.entry(kind).or_default().extend(ids);
        self
    }

    /// The ids of the items that restore health.
    pub fn with_hp_items(self, ids: impl IntoIterator<Item = i64>) -> Self {
        self.with_items(Kind::Health, ids)
    }

    /// The ids of the items that restore mana.
    pub fn with_mp_items(self, ids: impl IntoIterator<Item = i64>) -> Self {
        self.with_items(Kind::Mana, ids)
    }

    fn ready(&self, kind: Kind, now: Duration) -> bool {
        let wait = match kind {
            Kind::Purification => PURIFICATION_RETRY,
            _ => RETRY,
        };
        self.asked
            .get(&kind)
            .is_none_or(|at| now.saturating_sub(*at) >= wait)
    }

    /// The lowest slot holding an item of a kind.
    fn slot_of(&self, world: &World, kind: Kind) -> Option<u8> {
        let items = self.items.get(&kind)?;
        world
            .inventory()
            .find(|(_, stack)| stack.quantity > 0 && items.contains(&stack.item_id))
            .map(|(slot, _)| slot)
    }

    /// An item of a kind for the character, when one is ready.
    fn own(&self, world: &World, kind: Kind, now: Duration) -> Option<(Kind, Action)> {
        if !self.ready(kind, now) {
            return None;
        }
        let slot = self.slot_of(world, kind)?;
        Some((kind, Action::UseItem { slot }))
    }

    /// A plain potion, or a vigor potion when the bag holds no plain one.
    fn potion(&self, world: &World, kind: Kind, now: Duration) -> Option<(Kind, Action)> {
        if self.slot_of(world, kind).is_some() {
            return self.own(world, kind, now);
        }
        self.own(world, Kind::Vigor, now)
    }

    fn for_character(&self, world: &World, now: Duration) -> Option<(Kind, Action)> {
        let under = |gauge: Option<Gauge>, mark: u32| gauge.is_some_and(|g| g.percent() < mark);
        let (health, mana, held) = (world.health(), world.mana(), world.status());
        let m = &self.marks;
        if under(health, m.health_below) {
            if let Some(got) = self.potion(world, Kind::Health, now) {
                return Some(got);
            }
        }
        if under(health, m.vigor_health_below) || under(mana, m.vigor_mana_below) {
            if let Some(got) = self.own(world, Kind::Vigor, now) {
                return Some(got);
            }
        }
        if m.universal && held & ELEMENTAL_STATES != 0 {
            if let Some(got) = self.own(world, Kind::Universal, now) {
                return Some(got);
            }
        }
        if m.purification && held & PURIFIABLE_STATES != 0 {
            if let Some(got) = self.own(world, Kind::Purification, now) {
                return Some(got);
            }
        }
        if under(mana, m.mana_below) {
            return self.potion(world, Kind::Mana, now);
        }
        None
    }

    fn for_pets(&self, world: &World, now: Duration) -> Option<(Kind, Action)> {
        let m = &self.marks;
        for pet in world.pets().filter(|pet| pet.health > 0) {
            // The kinds the server gives a health potion to.
            let drinks = matches!(
                pet.kind,
                PetKind::Fighter | PetKind::Ride | PetKind::Transport
            );
            if drinks
                && pet.health_percent().is_some_and(|p| p < m.pet_health_below)
                && self.ready(Kind::PetHealth, now)
            {
                if let Some(slot) = self.slot_of(world, Kind::PetHealth) {
                    let action = Action::UseItemOnPet { slot, pet: pet.id };
                    return Some((Kind::PetHealth, action));
                }
            }
            if pet.kind == PetKind::Fighter
                && pet.hunger_percent().is_some_and(|p| p < m.pet_hunger_below)
                && self.ready(Kind::PetHunger, now)
            {
                if let Some(slot) = self.slot_of(world, Kind::PetHunger) {
                    let action = Action::UseItemOnPet { slot, pet: pet.id };
                    return Some((Kind::PetHunger, action));
                }
            }
        }
        if !m.pet_revival || !self.ready(Kind::PetRevival, now) {
            return None;
        }
        let dead = world
            .inventory()
            .map(|(slot, _)| slot)
            .filter(|slot| world.pet_item(*slot) == Some(PetItemState::Dead))
            .find(|slot| {
                self.revived
                    .get(slot)
                    .is_none_or(|at| now.saturating_sub(*at) >= REVIVAL_RETRY)
            })?;
        let slot = self.slot_of(world, Kind::PetRevival)?;
        Some((
            Kind::PetRevival,
            Action::RevivePet {
                slot,
                pet_item: dead,
            },
        ))
    }
}

impl Behaviour for Protect {
    fn name(&self) -> &str {
        "protect"
    }

    fn lane(&self) -> Lane {
        Lane::Instant
    }

    fn priority(&self) -> i32 {
        100
    }

    fn decide(&mut self, world: &World, now: Duration) -> Option<Action> {
        // Before the game has told the health, the character is taken to
        // be alive.
        if world.health().is_some_and(|h| h.current == 0) {
            return None;
        }
        let (kind, action) = self
            .for_character(world, now)
            .or_else(|| self.for_pets(world, now))?;
        self.asked.insert(kind, now);
        if let Action::RevivePet { pet_item, .. } = action {
            self.revived.insert(pet_item, now);
        }
        Some(action)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::GameEvent;
    use crate::world::{EntityId, ItemStack, Pet};

    const HP_POTION: i64 = 10;
    const MP_POTION: i64 = 20;
    const VIGOR: i64 = 30;
    const UNIVERSAL: i64 = 40;
    const PURIFICATION: i64 = 50;
    const PET_HP: i64 = 60;
    const PET_FOOD: i64 = 70;
    const PET_REVIVAL: i64 = 80;

    fn world(hp: u32, mp: u32, bag: &[(u8, i64, u32)]) -> World {
        let mut world = World::new();
        world.apply(&GameEvent::Connected);
        world.apply(&GameEvent::Health(Gauge {
            current: hp,
            max: 100,
        }));
        world.apply(&GameEvent::Mana(Gauge {
            current: mp,
            max: 100,
        }));
        world.apply(&GameEvent::Inventory(
            bag.iter()
                .map(|&(slot, item_id, quantity)| (slot, ItemStack { item_id, quantity }))
                .collect(),
        ));
        world
    }

    fn protect() -> Protect {
        Protect::new(50, 30)
            .with_hp_items([HP_POTION])
            .with_mp_items([MP_POTION])
    }

    fn every_kind(marks: Marks) -> Protect {
        Protect::with_marks(marks)
            .with_items(Kind::Health, [HP_POTION])
            .with_items(Kind::Mana, [MP_POTION])
            .with_items(Kind::Vigor, [VIGOR])
            .with_items(Kind::Universal, [UNIVERSAL])
            .with_items(Kind::Purification, [PURIFICATION])
            .with_items(Kind::PetHealth, [PET_HP])
            .with_items(Kind::PetHunger, [PET_FOOD])
            .with_items(Kind::PetRevival, [PET_REVIVAL])
    }

    fn secs(s: f32) -> Duration {
        Duration::from_secs_f32(s)
    }

    const BAG: [(u8, i64, u32); 4] = [
        (2, 99, 5),
        (4, MP_POTION, 3),
        (7, HP_POTION, 3),
        (9, HP_POTION, 8),
    ];

    const FULL_BAG: [(u8, i64, u32); 8] = [
        (1, HP_POTION, 5),
        (2, MP_POTION, 5),
        (3, VIGOR, 5),
        (4, UNIVERSAL, 5),
        (5, PURIFICATION, 5),
        (6, PET_HP, 5),
        (7, PET_FOOD, 5),
        (8, PET_REVIVAL, 5),
    ];

    #[test]
    fn drinks_for_health_under_the_mark_from_the_lowest_slot() {
        let mut p = protect();
        assert_eq!(p.decide(&world(50, 100, &BAG), secs(0.0)), None);
        assert_eq!(
            p.decide(&world(49, 100, &BAG), secs(0.0)),
            Some(Action::UseItem { slot: 7 })
        );
    }

    #[test]
    fn waits_before_the_next_potion_of_a_kind() {
        let mut p = protect();
        let low = world(10, 100, &BAG);
        assert!(p.decide(&low, secs(0.0)).is_some());
        assert_eq!(p.decide(&low, secs(1.4)), None);
        assert_eq!(p.decide(&low, secs(1.5)), Some(Action::UseItem { slot: 7 }));
    }

    #[test]
    fn health_goes_first_and_mana_does_not_wait_for_it() {
        let mut p = protect();
        let both_low = world(10, 10, &BAG);
        assert_eq!(
            p.decide(&both_low, secs(0.0)),
            Some(Action::UseItem { slot: 7 })
        );
        // Each kind has its own lock on the server.
        assert_eq!(
            p.decide(&both_low, secs(0.1)),
            Some(Action::UseItem { slot: 4 })
        );
        assert_eq!(p.decide(&world(90, 30, &BAG), secs(4.0)), None);
    }

    #[test]
    fn without_a_health_potion_it_still_drinks_for_mana() {
        let bag = [(4, MP_POTION, 1)];
        assert_eq!(
            protect().decide(&world(10, 10, &bag), secs(0.0)),
            Some(Action::UseItem { slot: 4 })
        );
    }

    #[test]
    fn drinks_nothing_when_dead_when_empty_or_when_it_knows_no_potions() {
        assert_eq!(protect().decide(&world(0, 0, &BAG), secs(0.0)), None);
        assert_eq!(protect().decide(&world(10, 10, &[]), secs(0.0)), None);
        assert_eq!(
            protect().decide(&world(10, 10, &[(7, HP_POTION, 0)]), secs(0.0)),
            None
        );
        assert_eq!(
            Protect::new(50, 30).decide(&world(10, 10, &BAG), secs(0.0)),
            None
        );
        // A side set to 0 is off.
        let mut hp_off = Protect::new(0, 30)
            .with_hp_items([HP_POTION])
            .with_mp_items([MP_POTION]);
        assert_eq!(hp_off.decide(&world(1, 100, &BAG), secs(0.0)), None);
        // Before the game has told the health, nothing is drunk for it.
        let mut unknown = World::new();
        unknown.apply(&GameEvent::Inventory(vec![(
            7,
            ItemStack {
                item_id: HP_POTION,
                quantity: 1,
            },
        )]));
        assert_eq!(protect().decide(&unknown, secs(0.0)), None);
        // The dead use no pill either.
        let mut dead = world(0, 50, &FULL_BAG);
        dead.apply(&GameEvent::Status { mask: 1 << 3 });
        let marks = Marks {
            universal: true,
            ..Marks::default()
        };
        assert_eq!(every_kind(marks).decide(&dead, secs(0.0)), None);
    }

    #[test]
    fn vigor_stands_in_for_a_missing_potion_and_has_marks_of_its_own() {
        let marks = Marks {
            health_below: 20,
            mana_below: 20,
            vigor_health_below: 40,
            ..Marks::default()
        };
        let mut p = every_kind(marks);
        // Under vigor's own mark only.
        assert_eq!(
            p.decide(&world(30, 100, &FULL_BAG), secs(0.0)),
            Some(Action::UseItem { slot: 3 })
        );
        // Under the health mark the health potion goes first.
        assert_eq!(
            every_kind(marks).decide(&world(10, 100, &FULL_BAG), secs(0.0)),
            Some(Action::UseItem { slot: 1 })
        );
        // No mana potion: vigor in its place.
        let bag = [(3, VIGOR, 1)];
        assert_eq!(
            every_kind(marks).decide(&world(100, 10, &bag), secs(0.0)),
            Some(Action::UseItem { slot: 3 })
        );
        // A health potion held back by its lock does not bring vigor in.
        let mut p = every_kind(Marks {
            health_below: 20,
            ..Marks::default()
        });
        let low = world(10, 100, &FULL_BAG);
        assert_eq!(p.decide(&low, secs(0.0)), Some(Action::UseItem { slot: 1 }));
        assert_eq!(p.decide(&low, secs(0.5)), None);
    }

    #[test]
    fn pills_for_the_states_each_one_treats() {
        let marks = Marks {
            universal: true,
            purification: true,
            ..Marks::default()
        };
        let held = |mask: u32| {
            let mut w = world(100, 100, &FULL_BAG);
            w.apply(&GameEvent::Status { mask });
            w
        };
        // Burn is elemental.
        assert_eq!(
            every_kind(marks).decide(&held(1 << 3), secs(0.0)),
            Some(Action::UseItem { slot: 4 })
        );
        // Sleep is not, and a Purification pill ends it; then it waits
        // the pill's reuse time.
        let mut p = every_kind(marks);
        assert_eq!(
            p.decide(&held(1 << 6), secs(0.0)),
            Some(Action::UseItem { slot: 5 })
        );
        assert_eq!(p.decide(&held(1 << 6), secs(19.0)), None);
        assert_eq!(
            p.decide(&held(1 << 6), secs(20.0)),
            Some(Action::UseItem { slot: 5 })
        );
        // Stun neither treats; with the marks off nothing is used.
        assert_eq!(every_kind(marks).decide(&held(1 << 14), secs(0.0)), None);
        assert_eq!(
            every_kind(Marks::default()).decide(&held(1 << 3 | 1 << 6), secs(0.0)),
            None
        );
    }

    fn with_pet(mut world: World, kind: PetKind, health: u32, hunger: Option<u16>) -> World {
        world.apply(&GameEvent::PetOut(Pet {
            id: EntityId::object(70),
            kind,
            name: None,
            health,
            max_health: Some(1000),
            hunger,
            level: None,
            item_slot: None,
        }));
        world
    }

    #[test]
    fn a_pet_is_given_its_potion_and_its_food_when_it_takes_them() {
        let marks = Marks {
            pet_health_below: 50,
            pet_hunger_below: 30,
            ..Marks::default()
        };
        let fang = EntityId::object(70);
        let hurt = with_pet(world(100, 100, &FULL_BAG), PetKind::Fighter, 400, None);
        assert_eq!(
            every_kind(marks).decide(&hurt, secs(0.0)),
            Some(Action::UseItemOnPet { slot: 6, pet: fang })
        );
        let hungry = with_pet(
            world(100, 100, &FULL_BAG),
            PetKind::Fighter,
            900,
            Some(2_500),
        );
        assert_eq!(
            every_kind(marks).decide(&hungry, secs(0.0)),
            Some(Action::UseItemOnPet { slot: 7, pet: fang })
        );
        let fed = with_pet(
            world(100, 100, &FULL_BAG),
            PetKind::Fighter,
            900,
            Some(3_000),
        );
        assert_eq!(every_kind(marks).decide(&fed, secs(0.0)), None);
        // A picking pet takes neither; a ride takes a potion and no food.
        let picker = with_pet(world(100, 100, &FULL_BAG), PetKind::Picker, 100, Some(0));
        assert_eq!(every_kind(marks).decide(&picker, secs(0.0)), None);
        let ride = with_pet(world(100, 100, &FULL_BAG), PetKind::Ride, 100, Some(0));
        assert_eq!(
            every_kind(marks).decide(&ride, secs(0.0)),
            Some(Action::UseItemOnPet { slot: 6, pet: fang })
        );
        // Without its most health, a pet's share is not known.
        let mut unknown = world(100, 100, &FULL_BAG);
        unknown.apply(&GameEvent::PetOut(Pet {
            id: fang,
            kind: PetKind::Fighter,
            name: None,
            health: 1,
            max_health: None,
            hunger: None,
            level: None,
            item_slot: None,
        }));
        assert_eq!(every_kind(marks).decide(&unknown, secs(0.0)), None);
        // The character comes first.
        let mut both = with_pet(world(100, 100, &FULL_BAG), PetKind::Fighter, 100, None);
        both.apply(&GameEvent::Health(Gauge {
            current: 10,
            max: 100,
        }));
        let marks = Marks {
            health_below: 50,
            ..marks
        };
        assert_eq!(
            every_kind(marks).decide(&both, secs(0.0)),
            Some(Action::UseItem { slot: 1 })
        );
    }

    #[test]
    fn a_dead_pets_item_is_revived_once_in_a_while() {
        let marks = Marks {
            pet_revival: true,
            ..Marks::default()
        };
        let mut w = world(100, 100, &[(3, 900, 1), (8, PET_REVIVAL, 2), (11, 901, 1)]);
        w.apply(&GameEvent::PetItem {
            slot: 11,
            state: PetItemState::Dead,
        });
        w.apply(&GameEvent::PetItem {
            slot: 3,
            state: PetItemState::Stored,
        });
        let mut p = every_kind(marks);
        let revive = Some(Action::RevivePet {
            slot: 8,
            pet_item: 11,
        });
        assert_eq!(p.decide(&w, secs(0.0)), revive);
        assert_eq!(p.decide(&w, secs(9.0)), None);
        assert_eq!(p.decide(&w, secs(10.0)), revive);
        assert_eq!(every_kind(Marks::default()).decide(&w, secs(0.0)), None);
    }
}
